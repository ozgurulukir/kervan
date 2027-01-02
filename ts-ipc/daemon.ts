/**
 * Daemon discovery over the well-known Kervan socket locations.
 *
 * Socket conventions are owned by `./platform.js` (the TypeScript mirror of
 * kervan-core/src/platform/paths.rs):
 *   POSIX:   fixed socket per fixedSocketPath(), fallback
 *            <temp>/kervan-sockets/<name> (incl. per-cwd hash names).
 *   Windows: named pipes `\\.\pipe\kervan-<file_name>`; discovery metadata
 *            anchors in <temp>/kervan-sockets/*.json (pipes cannot be
 *            stat'ed, so no existsSync probes on win32).
 *
 * Discovery scans both the socket dir and the fixed socket's directory
 * (`daemonMetaDirs()`), because the daemon drops its meta JSON next to the
 * socket it bound — and on Linux those two directories differ: the fixed
 * rendezvous stays `$XDG_RUNTIME_DIR`-rooted while `$KERVAN_SOCKET_DIR`
 * relocates the socket dir. Scanning both is what closes issue #320 AC3
 * without moving the rendezvous the Rust daemon owns.
 */
import * as fs from "fs";
import * as path from "path";
import {
  fixedSocketPath as platformFixedSocketPath,
  fsProbeSupported,
  isDaemonAbsentError,
  isWindows,
  getSocketDir as platformGetSocketDir,
  probeSocketAnswer,
  resolveDaemonConnectPath,
} from "./platform.js";
import type { DaemonSocketObservation } from "./daemonStatus.js";
import { IpcClient } from "./client.js";
import { createLogger } from "./logger.js";
import { isWorkspaceUntrustedError } from "./trust.js";
import {
  type DaemonInfo,
  metaFileTrustworthy,
  processAlive,
  socketEndpointTrustworthy,
  validateDaemonMeta,
} from "./daemonMeta.js";

export type { DaemonInfo };
export { validateDaemonMeta };

const logger = createLogger("ts-ipc");

export interface DaemonConnectorOptions {
  /**
   * Fallback session id used when connecting without an explicit
   * shared session (e.g. 'feishu', 'whatsapp').
   */
  sessionTag?: string;
  /**
   * Rewrite the initialize params just before they are sent. Gateways with
   * per-surface cwd/session overrides (e.g. KERVAN_TELEGRAM_CWD) use this
   * instead of forking the connect/retry loop. The rewritten params are also
   * exposed via `lastInitParams` so control channels can reuse the same
   * session key.
   */
  initParamsOverride?: (
    params: Record<string, unknown>,
    info: DaemonInfo,
  ) => Record<string, unknown>;
  /**
   * Timeout in milliseconds for the `initialize` handshake RPC.
   * Defaults to 10_000 ms.
   */
  initTimeoutMs?: number;
}

// Back-compat re-export — the platform module is the single source.
export { getSocketDir } from "./platform.js";

export function resolveFixedSocket(): string | null {
  return platformFixedSocketPath();
}

/**
 * Build the initialize params `DaemonConnector.connect` sends. Control
 * channels must reuse this so both connections derive the same session key.
 */
export function buildDaemonInitParams(
  info: DaemonInfo,
  sharedSessionId: string,
): Record<string, unknown> {
  return {
    cwd: info.cwd,
    settings: {},
    protocol_version: "1",
    shared_session_id: sharedSessionId,
  };
}

/**
 * Select the most recently started daemon from a list.
 * Returns null if the list is empty.
 */
export function selectNewestDaemon(daemons: DaemonInfo[]): DaemonInfo | null {
  if (daemons.length === 0) return null;
  return daemons.reduce((newest, d) =>
    new Date(d.started_at).getTime() > new Date(newest.started_at).getTime()
      ? d
      : newest,
  );
}

/**
 * Directories the default discovery pass scans: the platform socket dir
 * (`$KERVAN_SOCKET_DIR`, else `<temp>/kervan-sockets`) **and** the directory
 * of the fixed rendezvous socket, de-duplicated.
 *
 * The daemon writes its meta JSON next to the socket it binds. On Linux the
 * fixed socket lives in `$XDG_RUNTIME_DIR` — not in `socket_dir()` — so a
 * scan rooted only at `getSocketDir()` reported a live, answering daemon as
 * absent (issue #320). The override deliberately does *not* move that fixed
 * socket (`fixedSocketPath()` mirrors `paths.rs:83-99`), so under
 * `KERVAN_SOCKET_DIR` the two directories differ and both must be scanned:
 * the override dir for override-registered daemons, the fixed socket's dir
 * for the machine-level rendezvous the Rust daemon still binds there.
 */
export function daemonMetaDirs(): string[] {
  const dirs = [platformGetSocketDir()];
  const fixed = platformFixedSocketPath();
  if (fixed) dirs.push(path.dirname(fixed));
  return [...new Set(dirs)];
}

/**
 * Scan a single daemon meta directory for meta files whose owning process is
 * still alive and whose socket endpoint exists. POSIX checks the socket file
 * exists (stale-meta regression guard, unchanged); win32 skips the probe —
 * named pipes cannot be stat'ed, liveness is the `processAlive` zero-signal
 * probe (EPERM-tolerant, #915) and IpcClient.connect maps the path onto the
 * pipe.
 *
 * Every record passes strict validation and an ownership/trust check before
 * it is reported (#463): shape-validated metadata, a regular user-owned meta
 * file, and (POSIX) a socket owned by the current user with no group/other
 * access bits.
 */
function scanMetaDir(dir: string): DaemonInfo[] {
  if (!fs.existsSync(dir)) return [];

  const daemons: DaemonInfo[] = [];
  for (const file of fs.readdirSync(dir)) {
    if (!file.endsWith(".json")) continue;
    const metaPath = path.join(dir, file);
    try {
      if (!metaFileTrustworthy(metaPath)) continue;
      const meta = validateDaemonMeta(
        JSON.parse(fs.readFileSync(metaPath, "utf-8")),
      );
      if (!meta) continue;
      // Check if the process is still alive (works on win32 too). EPERM is
      // "alive but unsignalable" (#915): a non-elevated client discovering
      // the SYSTEM-owned service daemon must not read it as dead.
      if (!processAlive(meta.pid)) continue;
      // Socket endpoint trust (POSIX checks existence, type, owner, mode;
      // win32 pipes cannot be stat'ed)
      if (fsProbeSupported() && !fs.existsSync(meta.socket)) continue;
      if (!socketEndpointTrustworthy(meta.socket)) continue;
      daemons.push(meta);
    } catch {
      /* skip invalid files */
    }
  }
  return daemons;
}

/**
 * Scan daemon meta directories for daemon meta files whose owning process is
 * still alive and whose socket file exists.
 *
 * `dir` is the hermetic seam: pass a single directory in tests (mirroring the
 * Rust `socket_dir_in` pattern). Omitted, discovery scans every well-known
 * rendezvous directory — see `daemonMetaDirs()` — and de-duplicates a daemon
 * that shows up in more than one.
 */
export function discoverDaemons(dir?: string): DaemonInfo[] {
  if (dir !== undefined) return scanMetaDir(dir);

  const seen = new Set<string>();
  const daemons: DaemonInfo[] = [];
  for (const metaDir of daemonMetaDirs()) {
    for (const meta of scanMetaDir(metaDir)) {
      const key = `${meta.pid}:${meta.socket}`;
      if (seen.has(key)) continue;
      seen.add(key);
      daemons.push(meta);
    }
  }
  return daemons;
}
export const discoverLegacyDaemons = discoverDaemons;

/**
 * Observe the socket/registry state doctor renders — the diagnostics behind
 * issue #320's "Daemon Socket" line.
 *
 * Two sources are gathered and never conflated:
 *   1. a cheap connect (the same one-shot clients open) to the paths a client
 *      would dial: the fixed rendezvous socket first, then the per-cwd
 *      fallback that `resolveDaemonConnectPath` selects — `socketAnswers`
 *      is the *only* thing that may claim a live daemon;
 *   2. `discoverDaemons()` for the registry count.
 *
 * `socketFilePresent` is reported separately so a socket file with no daemon
 * behind it can be named as stale instead of masquerading as live (AC2).
 */
export async function probeDaemonSocket(
  cwd: string = process.cwd(),
  options: { probeTimeoutMs?: number; discoveryDir?: string } = {},
): Promise<DaemonSocketObservation> {
  const fixedSocket = platformFixedSocketPath();
  const connectPath = resolveDaemonConnectPath(cwd);

  // Fixed rendezvous first (the machine-level single daemon), then whatever
  // path an IPC client would actually dial for this cwd.
  const candidates = [...new Set([fixedSocket, connectPath])].filter(
    (candidate): candidate is string => Boolean(candidate),
  );

  let answeringSocket: string | null = null;
  if (candidates.length > 0) {
    try {
      answeringSocket = await Promise.any(
        candidates.map(async (candidate) => {
          const answered = await probeSocketAnswer(
            candidate,
            options.probeTimeoutMs,
          );
          if (!answered) {
            throw new Error(`Socket did not answer: ${candidate}`);
          }
          return candidate;
        }),
      );
    } catch {
      answeringSocket = null;
    }
  }

  return {
    socketPath: answeringSocket ?? fixedSocket ?? connectPath ?? null,
    socketFilePresent:
      fsProbeSupported() && Boolean(fixedSocket && fs.existsSync(fixedSocket)),
    socketAnswers: answeringSocket !== null,
    liveDaemons: discoverDaemons(options.discoveryDir).length,
  };
}

export class DaemonConnector {
  private readonly sessionTag: string;
  private readonly initParamsOverride?: DaemonConnectorOptions["initParamsOverride"];
  private readonly initTimeoutMs: number;
  private reconnectCountValue = 0;
  private lastDisconnectErrorValue: Error | null = null;
  private lastConnectAtValue: Date | null = null;
  private lastInitParamsValue: Record<string, unknown> = {};
  private lastInitResultValue: Record<string, unknown> = {};
  get reconnectCount(): number {
    return this.reconnectCountValue;
  }
  get lastDisconnectError(): Error | null {
    return this.lastDisconnectErrorValue;
  }
  get lastConnectAt(): Date | null {
    return this.lastConnectAtValue;
  }

  /** Client id assigned to the most recent connection's initialize (null on legacy daemons). */
  private lastClientIdValue: number | null = null;

  get lastClientId(): number | null {
    return this.lastClientIdValue;
  }

  /** Effective initialize params sent on the most recent connection. */
  get lastInitParams(): Record<string, unknown> {
    return this.lastInitParamsValue;
  }

  /** Full initialize response from the most recent connection. */
  get lastInitResult(): Record<string, unknown> {
    return this.lastInitResultValue;
  }

  constructor(options: DaemonConnectorOptions = {}) {
    this.sessionTag = options.sessionTag ?? "home";
    this.initParamsOverride = options.initParamsOverride;
    this.initTimeoutMs = options.initTimeoutMs ?? 10_000;
  }

  /**
   * Discover running Kervan daemon instances by scanning metadata files.
   */
  discover(): DaemonInfo[] {
    return discoverDaemons();
  }

  /**
   * Connect to a daemon via UDS and send initialize.
   * Optionally passes sharedSessionId for session affinity.
   */
  async connect(
    info: DaemonInfo,
    sharedSessionId?: string,
  ): Promise<IpcClient> {
    const client = new IpcClient({ requestTimeoutMs: 0 });
    await client.connect(info.socket);
    this.lastConnectAtValue = new Date();
    const initParams = buildDaemonInitParams(
      info,
      sharedSessionId ?? this.sessionTag,
    );
    const effectiveParams = this.initParamsOverride
      ? this.initParamsOverride(initParams, info)
      : initParams;
    this.lastInitParamsValue = effectiveParams;
    let initResult: Record<string, unknown>;
    try {
      initResult = await client.request<Record<string, unknown>>(
        "initialize",
        effectiveParams,
        this.initTimeoutMs,
      );
    } catch (err) {
      await client.disconnect().catch(() => {});
      throw err;
    }
    client.onDisconnect((error) => {
      this.reconnectCountValue++;
      this.lastDisconnectErrorValue = error;
    });
    this.lastInitResultValue = initResult ?? {};
    this.lastClientIdValue =
      typeof initResult?.client_id === "number" ? initResult.client_id : null;
    return client;
  }

  /**
   * Discover and connect to the newest daemon.
   * Retries every retryIntervalMs for up to maxWaitMs.
   * Optionally passes sharedSessionId for session affinity.
   */
  async discoverAndConnect(
    maxWaitMs: number = 60_000,
    retryIntervalMs: number = 5_000,
    sharedSessionId?: string,
  ): Promise<{ client: IpcClient; info: DaemonInfo; clientId: number | null }> {
    const deadline = Date.now() + maxWaitMs;
    let lastError: Error | null = null;

    while (Date.now() < deadline) {
      // Fixed rendezvous first. POSIX stats the socket file (the stale-
      // socket guard); win32 has no stat-able fixed socket file —
      // `resolveFixedSocket()` is null there — so the well-known named
      // pipe from `resolveDaemonConnectPath()` is attempted directly and
      // absence surfaces from the connect itself (#1506).
      const fixedSocket = isWindows()
        ? resolveDaemonConnectPath(process.cwd())
        : resolveFixedSocket();
      if (fixedSocket && (isWindows() || fs.existsSync(fixedSocket))) {
        const fixedInfo: DaemonInfo = {
          pid: 0,
          cwd: process.cwd(),
          session_id: sharedSessionId ?? this.sessionTag,
          socket: fixedSocket,
          started_at: new Date().toISOString(),
        };
        try {
          const client = await this.connect(fixedInfo, sharedSessionId);
          return { client, info: fixedInfo, clientId: this.lastClientIdValue };
        } catch (err: any) {
          // Fail closed immediately on a structured trust deny: the daemon
          // refuses every retry, and retrying would bury the remediation
          // under retry noise. Messaging surfaces never auto-approve.
          if (isWorkspaceUntrustedError(err)) throw err;
          // win32: an absent fixed pipe is "not found", exactly like an
          // empty discovery — not a failed attempt worth a warning or a
          // "Last error" tail (the daemon always binds the fixed pipe
          // when it runs; absence means it is not running).
          if (isWindows() && isDaemonAbsentError(err)) continue;
          lastError = err instanceof Error ? err : new Error(String(err));
          logger.warn(
            `Fixed daemon connect failed (socket=${fixedSocket}): ${lastError.message}`,
          );
        }
      }
      const daemons = this.discover();
      const best = selectNewestDaemon(daemons);
      if (best) {
        try {
          const client = await this.connect(best, sharedSessionId);
          return { client, info: best, clientId: this.lastClientIdValue };
        } catch (err: any) {
          // Same fail-closed rule as the fixed-socket path above.
          if (isWorkspaceUntrustedError(err)) throw err;
          lastError = err instanceof Error ? err : new Error(String(err));
          logger.warn(
            `Daemon connect failed (pid=${best.pid}, socket=${best.socket}): ${lastError.message}`,
          );
        }
      }
      await sleep(retryIntervalMs);
    }

    const tail = lastError ? ` Last error: ${lastError.message}` : "";
    throw new Error(
      `No Kervan daemon found after ${maxWaitMs / 1000}s. Start one with: kervan.${tail}`,
    );
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

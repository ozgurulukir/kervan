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
  getSocketDir as platformGetSocketDir,
  isWindows,
  probeSocketAnswer,
  resolveDaemonConnectPath,
} from "./platform.js";
import type { DaemonSocketObservation } from "./daemonStatus.js";
import { IpcClient } from "./client.js";
import { createLogger } from "./logger.js";
import { isWorkspaceUntrustedError } from "./trust.js";

const logger = createLogger("ts-ipc");

export interface DaemonInfo {
  pid: number;
  cwd: string;
  session_id: string;
  socket: string;
  started_at: string;
}

export interface DaemonConnectorOptions {
  /**
   * Fallback session id used when connecting without an explicit
   * shared session (e.g. 'feishu', 'whatsapp').
   */
  sessionTag?: string;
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
 * Validate a parsed rendezvous metadata record (#463). Discovery used to
 * cast every parsed JSON file to `DaemonInfo` and connect to whatever socket
 * path it recorded. The rendezvous directory is owner-only (0700), so this
 * is not a cross-user interception path today — but the directory can be
 * redirected via `KERVAN_SOCKET_DIR`, and every field is now checked before
 * a client dials anything: an integer process id, string cwd/session, an
 * absolute socket path, and a parseable timestamp.
 *
 * Returns null (and logs) for anything that fails validation — a malformed
 * meta file is skipped, never trusted.
 */
export function validateDaemonMeta(value: unknown): DaemonInfo | null {
  if (typeof value !== "object" || value === null) return null;
  const meta = value as Record<string, unknown>;
  const pid = meta.pid;
  if (typeof pid !== "number" || !Number.isInteger(pid) || pid <= 0) {
    logger.warn(`daemon meta rejected: pid is not a positive integer`);
    return null;
  }
  if (typeof meta.cwd !== "string" || meta.cwd.length === 0) {
    logger.warn(`daemon meta rejected: cwd missing`);
    return null;
  }
  if (typeof meta.session_id !== "string" || meta.session_id.length === 0) {
    logger.warn(`daemon meta rejected: session_id missing`);
    return null;
  }
  const socket = meta.socket;
  if (typeof socket !== "string" || socket.length === 0) {
    logger.warn(`daemon meta rejected: socket missing`);
    return null;
  }
  // Platform-aware absoluteness: win32 named-pipe paths (`\\.\pipe\…`) are
  // absolute only under the win32 path flavor, and tests stub the platform
  // on any host — mirror `platform.toConnectPath`'s handling.
  const absolute = isWindows()
    ? path.win32.isAbsolute(socket)
    : path.isAbsolute(socket);
  if (!absolute) {
    logger.warn(`daemon meta rejected: socket path is not absolute: ${socket}`);
    return null;
  }
  if (typeof meta.started_at !== "string") {
    logger.warn(`daemon meta rejected: started_at missing`);
    return null;
  }
  const startedAt = new Date(meta.started_at);
  if (Number.isNaN(startedAt.getTime())) {
    logger.warn(
      `daemon meta rejected: started_at is not a parseable timestamp`,
    );
    return null;
  }
  return {
    pid,
    cwd: meta.cwd,
    session_id: meta.session_id,
    socket,
    started_at: meta.started_at,
  };
}

/**
 * Whether a socket endpoint (POSIX) is a socket owned by the current user
 * with no group or other access (#463). The daemon creates it 0600 inside a
 * 0700 directory; a socket that is absent, not a socket, foreign-owned, or
 * world-accessible means the rendezvous was redirected or tampered with and
 * must not be dialed. win32 named pipes cannot be stat'ed — returns true
 * (liveness is the connect itself).
 */
function socketEndpointTrustworthy(socketPath: string): boolean {
  if (!fsProbeSupported()) return true;
  let stats: fs.Stats;
  try {
    stats = fs.lstatSync(socketPath);
  } catch {
    return false; // stale meta: socket vanished
  }
  if (!stats.isSocket()) {
    logger.warn(`daemon socket rejected: not a socket: ${socketPath}`);
    return false;
  }
  const uid = process.getuid?.();
  if (typeof uid === "number" && stats.uid !== uid) {
    logger.warn(`daemon socket rejected: foreign owner: ${socketPath}`);
    return false;
  }
  if ((stats.mode & 0o077) !== 0) {
    logger.warn(
      `daemon socket rejected: group/other access bits set: ${socketPath}`,
    );
    return false;
  }
  return true;
}

/**
 * Whether a meta *file* is safe to read (#463): a regular file (never a
 * symlink — a redirected rendezvous could point one at anything) owned by
 * the current user on POSIX. The daemon writes it umask-default inside a
 * 0700 directory, so the containing directory is the effective boundary and
 * the file's own mode is not enforced.
 */
function metaFileTrustworthy(metaPath: string): boolean {
  let stats: fs.Stats;
  try {
    stats = fs.lstatSync(metaPath);
  } catch {
    return false;
  }
  if (!stats.isFile()) return false;
  const uid = process.getuid?.();
  if (typeof uid === "number" && stats.uid !== uid) return false;
  return true;
}

/**
 * Scan a single daemon meta directory for meta files whose owning process is
 * still alive and whose socket endpoint exists. POSIX checks the socket file
 * exists (stale-meta regression guard, unchanged); win32 skips the probe —
 * named pipes cannot be stat'ed, liveness is the `process.kill(pid, 0)` check
 * and IpcClient.connect maps the path onto the pipe.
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
      // Check if the process is still alive (works on win32 too)
      try {
        process.kill(meta.pid, 0);
      } catch {
        continue; // dead process
      }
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
  private reconnectCountValue = 0;
  private lastDisconnectErrorValue: Error | null = null;
  private lastConnectAtValue: Date | null = null;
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

  constructor(options: DaemonConnectorOptions = {}) {
    this.sessionTag = options.sessionTag ?? "home";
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
    client.onDisconnect((error) => {
      this.reconnectCountValue++;
      this.lastDisconnectErrorValue = error;
    });
    const initParams = buildDaemonInitParams(
      info,
      sharedSessionId ?? this.sessionTag,
    );
    const initResult = await client.request<{ client_id?: number }>(
      "initialize",
      initParams,
    );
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
      const fixedSocket = resolveFixedSocket();
      if (fixedSocket && fs.existsSync(fixedSocket)) {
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

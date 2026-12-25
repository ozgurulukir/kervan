/**
 * Platform path resolution — the single TypeScript mirror of
 * `kervan-core/src/platform/paths.rs` (Faz 1).
 *
 * Unix behavior is byte-for-byte the historical one:
 *   - Fixed socket: Linux uses `$XDG_RUNTIME_DIR/<name>` (flat file, only
 *     when the runtime dir exists); other unices use
 *     `<temp>/kervan-sockets/<name>`.
 *   - Fallback socket (per-cwd hash names): `<socket_dir()>/<name>`.
 *
 * The one overlay on that derivation is `KERVAN_SOCKET_DIR`: a non-blank
 * value pins `<socket_dir()>` — the directory anchoring per-cwd hash sockets
 * and the `*.json` discovery metadata — exactly like the Rust override. It
 * deliberately does **not** move the Linux fixed socket: `paths.rs:83-99`
 * keeps `fixed_socket_path()` `$XDG_RUNTIME_DIR`-rooted regardless of the
 * override, and the daemon that actually binds that socket is Rust, so a
 * TypeScript client that fabricated a relocated rendezvous would dial a path
 * nobody listens on (issue #320 AC3 — discovery covers both directories
 * instead; see `daemonMetaDirs()`).
 *
 * Windows maps the same logical socket file names onto named pipes:
 *   `\\.\pipe\kervan-<file_name>` (exactly the Rust derivation: the
 *   namespaced suffix is `kervan-<file_name>`, interprocess prepends the
 *   `\\.\pipe\` root). Named pipes cannot be stat'ed, so every
 *   `fs.existsSync` pre-check must be skipped on win32 — see
 *   `fsProbeSupported`, `probeSocketAnswer` and `connectUntilClosed`.
 *
 * Derivation parity is pinned by `ts-ipc/test-vectors.json`, a shared
 * fixture also asserted by the Rust unit tests in
 * `kervan-core/src/platform/paths.rs`. KEEP THIS FILE IN SYNC ON BOTH
 * SIDES: adding a vector requires updating both test suites in the same
 * commit.
 */
import * as crypto from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { SOCKET_NAME } from "./brand.js";

const SOCKET_DIR_NAME = "kervan-sockets";

/** Windows named-pipe root (Node `net` accepts this form directly). */
const WIN32_PIPE_ROOT = "\\\\.\\pipe\\";

/**
 * Whether the running platform is Windows. Read at call time (never cached
 * at module load) so tests can stub `process.platform`.
 */
export function isWindows(): boolean {
  return process.platform === "win32";
}

/**
 * `KERVAN_SOCKET_DIR` when it pins the socket root (non-blank), else `null`.
 * The predicate behind `getSocketDir()` only: the Rust daemon applies the
 * override to `socket_dir()`-anchored artifacts alone and keeps the Linux
 * fixed socket `$XDG_RUNTIME_DIR`-rooted (`paths.rs:83-99`), so
 * `fixedSocketPath()` must not consult this.
 *
 * The override is validated before it is trusted (#463): a relative or empty
 * path is a configuration error and fails fast — the value anchors discovery
 * metadata (and on unix the sockets themselves), so a bogus value must not
 * silently produce a differently-rooted rendezvous. On POSIX, a directory
 * that already exists must be owned by the current user with no group/other
 * access; the daemon creates it 0700, so anything wider means the rendezvous
 * was relocated somewhere shared and dialing it would trust strangers.
 */
function socketDirOverride(): string | null {
  const override = process.env.KERVAN_SOCKET_DIR;
  if (!override || override.trim().length === 0) return null;
  if (!path.isAbsolute(override)) {
    throw new Error(
      `KERVAN_SOCKET_DIR must be an absolute path, got: "${override}"`,
    );
  }
  if (!isWindows()) {
    let stats: fs.Stats | null = null;
    try {
      stats = fs.statSync(override);
    } catch {
      stats = null; // does not exist yet — the daemon will create it 0700
    }
    if (stats?.isDirectory()) {
      const uid = process.getuid?.();
      if (
        (typeof uid === "number" && stats.uid !== uid) ||
        (stats.mode & 0o077) !== 0
      ) {
        throw new Error(
          `KERVAN_SOCKET_DIR "${override}" is not owner-only (expected 0700, user-owned); refusing to trust it for socket discovery`,
        );
      }
    }
  }
  return override;
}

/**
 * Directory anchoring local-socket metadata (`<socket>.json` sibling meta
 * files written by the daemon). On unix the socket files live here too;
 * on Windows the named pipes live in the pipe namespace while this
 * directory still anchors their discovery metadata — mirroring the Rust
 * `paths::socket_dir()` (temp root; the Linux XDG branch of the Rust
 * helper is folded into `fixedSocketPath`, matching the historical
 * TypeScript behavior of this directory).
 *
 * `KERVAN_SOCKET_DIR` is consulted first on every platform (a non-blank
 * value wins verbatim, exactly like the Rust override): it lets a Windows
 * service running as LocalSystem and the user's CLI agree on one metadata
 * root. Without it the historical `<tmpdir>/kervan-sockets` resolution is
 * unchanged.
 */
export function getSocketDir(): string {
  return socketDirOverride() ?? path.join(os.tmpdir(), SOCKET_DIR_NAME);
}

/**
 * Per-cwd fallback socket file name (`kervan-cwd-<hash>.sock`) — mirrors
 * the daemon's per-cwd hash socket naming. Pair with `resolveConnectPath`.
 */
export function cwdHashSocketName(cwd: string): string {
  const hash = crypto
    .createHash("sha256")
    .update(cwd)
    .digest("hex")
    .slice(0, 16);
  return `kervan-cwd-${hash}.sock`;
}

/**
 * Logical named-pipe suffix for a socket file name — the TypeScript mirror
 * of Rust `paths::pipe_suffix()` (`kervan-<file_name>`; `None` on unix).
 */
export function pipeSuffix(name: string): string | null {
  return isWindows() ? `kervan-${name}` : null;
}

/**
 * Full connect path for a socket *file name*:
 *   POSIX: `<socket_dir>/<name>.sock` — byte-for-byte the historical join.
 *   win32: `\\.\pipe\kervan-<name>` — literally the Rust derivation
 *   (`\\.\pipe\` + `pipeSuffix(name)`).
 */
export function resolveConnectPath(name: string): string {
  const suffix = pipeSuffix(name);
  if (suffix) return `${WIN32_PIPE_ROOT}${suffix}`;
  return path.join(getSocketDir(), name);
}

/**
 * Map an arbitrary daemon socket path — as stored in the daemon's meta
 * file (`meta.socket`) or printed on its `SOCKET:` startup line — onto the
 * platform's connect path. Identity on unix; on win32 the file name is
 * re-derived onto the named pipe (already-pipe paths pass through).
 */
export function toConnectPath(socketPath: string): string {
  if (!isWindows()) return socketPath;
  if (socketPath.startsWith(WIN32_PIPE_ROOT)) return socketPath;
  // win32 basename explicitly: the runtime's path module may be posix
  // (tests stub process.platform), and the basename rule is win32-local.
  return resolveConnectPath(path.win32.basename(socketPath));
}

/**
 * Preferred fixed daemon socket path for the machine-level single daemon —
 * the TypeScript mirror of Rust `paths::fixed_socket_path()`:
 *   Linux: `$XDG_RUNTIME_DIR/<name>` when the runtime dir exists, else
 *   `null` (callers fall back to the per-cwd hash socket).
 *   win32: `null` — there is no stat-able socket file; discovery goes
 *   through the meta-directory scan and named pipes.
 *   Other unices: `<socket_dir>/<name>`.
 *
 * `KERVAN_SOCKET_DIR` is deliberately **not** honored here: the Rust daemon
 * that binds this socket keeps the Linux fixed path `$XDG_RUNTIME_DIR`-rooted
 * regardless of the override (`kervan-core/src/platform/paths.rs:83-99`,
 * `docs/internals/README.md`, `docs/configuration/README.md`). Honoring it in the TS mirror
 * would fabricate a rendezvous nobody listens on — doctor would print Idle
 * while the daemon answers, and clients would dial a dead path. The override
 * only moves `getSocketDir()` (per-cwd hash sockets + discovery metadata);
 * `daemonMetaDirs()` scans *both* directories so discovery still finds a
 * daemon registered next to either socket.
 */
export function fixedSocketPath(): string | null {
  if (isWindows()) return null;
  if (process.platform === "linux") {
    const runtimeDir = process.env.XDG_RUNTIME_DIR;
    return runtimeDir && isExistingDir(runtimeDir)
      ? path.join(runtimeDir, SOCKET_NAME)
      : null;
  }
  return path.join(getSocketDir(), SOCKET_NAME);
}

/**
 * Socket connect path for one-shot clients: fixed daemon socket first,
 * per-cwd fallback second — the TypeScript mirror of the Rust daemon-client
 * `resolve_daemon_socket` (fixed first).
 *
 * POSIX stats the fixed socket file first (stale-socket regression guard,
 * unchanged). win32 has no stat-able fixed socket file, so the fixed pipe is
 * attempted directly and absence surfaces from the connect itself: the
 * daemon always binds the fixed socket there (`paths::fixed_socket_path` is
 * always `Some` on Windows), so falling through to the per-cwd pipe would
 * miss it.
 */
export function resolveDaemonConnectPath(cwd: string): string {
  if (isWindows()) return resolveConnectPath(SOCKET_NAME);
  const fixed = fixedSocketPath();
  if (fixed && fs.existsSync(fixed)) return fixed;
  return path.join(getSocketDir(), cwdHashSocketName(cwd));
}

function isExistingDir(dir: string): boolean {
  try {
    return fs.existsSync(dir);
  } catch {
    return false;
  }
}

/**
 * Whether a filesystem pre-check (`fs.existsSync`) is meaningful for the
 * platform's daemon sockets. Named pipes cannot be stat'ed — win32
 * callers must attempt the connect instead of probing the filesystem.
 */
export function fsProbeSupported(): boolean {
  return !isWindows();
}

/** Error codes that mean "no daemon is listening there". */
const DAEMON_ABSENT_CODES = new Set(["ENOENT", "ECONNREFUSED"]);

/**
 * Whether a connect failure means the daemon is absent (vs a real
 * transport/config error). On win32 a missing pipe surfaces as ECONNREFUSED
 * or ENOENT from `net.connect`; on unix a missing socket file is ENOENT.
 */
export function isDaemonAbsentError(err: unknown): boolean {
  const code = (err as NodeJS.ErrnoException | null)?.code;
  return typeof code === "string" && DAEMON_ABSENT_CODES.has(code);
}

/**
 * Connect without any filesystem pre-check — the existsSync-free connect
 * path named pipes require. Resolves `true` once connected; resolves
 * `false` when the daemon is absent (ENOENT / ECONNREFUSED); rethrows
 * anything else. Disconnection afterwards is handled by the client's
 * `onDisconnect` handlers, exactly like a direct `IpcClient.connect`.
 */
export async function connectUntilClosed(
  client: { connect(socketPath: string): Promise<void> },
  socketPath: string,
): Promise<boolean> {
  try {
    await client.connect(socketPath);
    return true;
  } catch (err) {
    if (isDaemonAbsentError(err)) return false;
    throw err;
  }
}

/**
 * Cheap liveness probe: does a daemon actually *answer* at `socketPath`?
 *
 * This is the handshake the one-shot clients open (`net.createConnection`
 * on the same connect path `IpcClient` dials), but deliberately sans
 * protocol: connect, then drop the socket. A socket *file* on disk says
 * nothing about the process behind it — a daemon killed without unlinking
 * leaves the file behind forever — so liveness must come from a connect,
 * never from `fs.existsSync` (issue #320 AC2).
 *
 * Resolves `true` the moment the connect succeeds, `false` on any failure
 * (missing file, refused, timed out, permission denied, …). Never rejects:
 * a probe is diagnostic, and doctor must not crash on an unusable socket.
 * `timeoutMs` bounds a socket that accepts nothing (a full listen backlog),
 * which would otherwise stall doctor indefinitely.
 */
export async function probeSocketAnswer(
  socketPath: string,
  timeoutMs: number = 500,
): Promise<boolean> {
  const connectPath = toConnectPath(socketPath);
  return new Promise<boolean>((resolve) => {
    const socket = net.createConnection(connectPath);
    const finish = (answered: boolean) => {
      socket.destroy();
      resolve(answered);
    };
    socket.once("connect", () => finish(true));
    socket.once("error", () => finish(false));
    socket.setTimeout(timeoutMs, () => finish(false));
  });
}

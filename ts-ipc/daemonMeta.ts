import * as fs from "fs";
import * as path from "path";
import { fsProbeSupported, isWindows } from "./platform.js";
import { createLogger } from "./logger.js";

const logger = createLogger("ts-ipc");

export interface DaemonInfo {
  pid: number;
  cwd: string;
  session_id: string;
  socket: string;
  started_at: string;
}

/**
 * Validate a parsed rendezvous metadata record (#463). Every field is checked
 * before a client dials anything: positive integer pid, string cwd/session,
 * an absolute socket path, and a parseable timestamp.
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
 * with no group or other access (#463).
 */
export function socketEndpointTrustworthy(socketPath: string): boolean {
  if (!fsProbeSupported()) return true;
  let stats: fs.Stats;
  try {
    stats = fs.lstatSync(socketPath);
  } catch {
    return false;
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
 * Whether a process answers a zero-signal probe, with the permission-denied
 * nuance discovery needs (#915): `process.kill(pid, 0)` fails with EPERM for
 * a live process the caller may not signal — a SYSTEM-owned service daemon
 * discovered by a non-elevated client on Windows — and ESRCH for a gone one.
 * A well-formed probe answers only those two, so EPERM leans alive while
 * every other failure reads as dead: ESRCH names no process, and a pid Node
 * refuses to probe at all (e.g. beyond int32, ERR_INVALID_ARG_TYPE) names
 * none either; for everything the probe lets through, the caller's
 * follow-up connect stays the authority. `kill` is injectable so tests can
 * exercise both codes without summoning a real privileged process.
 */
export function processAlive(
  pid: number,
  kill: (pid: number, signal?: number) => void = (p, s) => process.kill(p, s),
): boolean {
  try {
    kill(pid, 0);
    return true;
  } catch (err) {
    return (err as NodeJS.ErrnoException)?.code === "EPERM";
  }
}

/**
 * Whether a meta file is a regular user-owned file (never a symlink) (#463).
 */
export function metaFileTrustworthy(
  metaPath: string,
  lstat: (p: string) => fs.Stats = (p) => fs.lstatSync(p),
  currentUid: number | undefined = process.getuid?.(),
): boolean {
  let stats: fs.Stats;
  try {
    stats = lstat(metaPath);
  } catch {
    return false;
  }
  if (!stats.isFile()) return false;
  // The caller may inject the trusted uid: a test that plants a "foreign"
  // uid must not depend on the CI runner's own uid (#1192 review).
  if (typeof currentUid === "number" && stats.uid !== currentUid) return false;
  return true;
}

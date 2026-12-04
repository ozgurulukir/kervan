/**
 * State-root paths for the WhatsApp gateway (#705).
 *
 * Three kinds of state used to be joined onto `os.homedir()` by hand: the pid
 * file, the reported log path, and — the one that matters — the linked-device
 * **credentials** in `whatsapp-auth/`. That split `/whatsapp` from a relocated
 * `KERVAN_HOME`, let a root the daemon never reads hold the session, and
 * resolved through the passwd entry when `HOME` was unset.
 *
 * All three come from the shared resolver. Nothing here is resolved from a
 * constructor: the paths are pure functions, the refusal and the one-time
 * adoption of a pre-#705 credential directory are explicit calls the entry point
 * makes after its own config checks, so importing or constructing a gateway in a
 * test can never move a live session.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { createLogger, setLogFile } from "kervan-ipc/logger";
import { kervanHomeOpt, kervanUserHomeOpt } from "kervan-ipc/config";

const logger = createLogger("whatsapp");

/** Directory (under the state root) holding the Baileys credential files. */
export const AUTH_DIR_NAME = "whatsapp-auth";

/** The Baileys credential file whose presence means "this directory is a session". */
export const CREDS_FILE_NAME = "creds.json";

/** The operator-facing refusal text, shared by the throw and the exit path. */
export const NO_STATE_ROOT =
  "No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so the WhatsApp gateway has nowhere to keep its pid file, logs and credentials. Set KERVAN_HOME or HOME and retry.";

/** Test seams: resolvers, the termination hook, the notice sink and fs probes. */
export interface StateRootSeams {
  /** State root (`KERVAN_HOME` else `~/.kervan`); default `kervanHomeOpt()`. */
  resolve?: () => string | null;
  /** The operator's real home, used only to find pre-#705 state. */
  userHome?: () => string | null;
  exit?: (code: number) => never;
  warn?: (line: string) => void;
  rename?: (from: string, to: string) => void;
  /** Where the log-file pointer is installed; default `setLogFile`. */
  logSink?: (file: string) => void;
  exists?: (file: string) => boolean;
}

const stateRoot = (seams: StateRootSeams) => (seams.resolve ?? kervanHomeOpt)();
const realHome = (seams: StateRootSeams) =>
  (seams.userHome ?? kervanUserHomeOpt)();
const fileExists = (seams: StateRootSeams) => seams.exists ?? fs.existsSync;
const warn = (seams: StateRootSeams, line: string) =>
  (seams.warn ?? ((l: string) => logger.warn(l)))(line);

/** `<state root>/whatsapp-gateway.pid`, or `null` when no state root resolves. */
export function pidFilePath(seams: StateRootSeams = {}): string | null {
  const dir = stateRoot(seams);
  return dir ? path.join(dir, "whatsapp-gateway.pid") : null;
}

/** `<state root>/logs/kervan-whatsapp.log`, or `null` with no state root. */
export function logFilePath(seams: StateRootSeams = {}): string | null {
  const dir = stateRoot(seams);
  return dir ? path.join(dir, "logs", "kervan-whatsapp.log") : null;
}

/** `<state root>/whatsapp-auth`, or `null` when no state root resolves. */
export function authDirPath(seams: StateRootSeams = {}): string | null {
  const dir = stateRoot(seams);
  return dir ? path.join(dir, AUTH_DIR_NAME) : null;
}

/** Where a pre-#705 release kept the credentials: `<real home>/.kervan/…`. */
export function legacyAuthDirPath(seams: StateRootSeams = {}): string | null {
  const home = realHome(seams);
  return home ? path.join(home, ".kervan", AUTH_DIR_NAME) : null;
}

/**
 * Whether `dir` holds a session. Gating on the credential file rather than on
 * the directory is what makes adoption retryable: the gateway creates its auth
 * directory on first connect, and an empty one must not shadow a legacy session.
 */
export function hasCredentials(
  dir: string,
  seams: StateRootSeams = {},
): boolean {
  return fileExists(seams)(path.join(dir, CREDS_FILE_NAME));
}

/**
 * The credential directory — **pure**, so it is safe inside a constructor.
 * Throws (never exits) when there is no state root: the entry point turns that
 * into `exit 1`, while a test gets a named failure instead of a dead runner.
 */
export function requireAuthDir(seams: StateRootSeams = {}): string {
  const dir = authDirPath(seams);
  if (!dir) throw new Error(NO_STATE_ROOT);
  return dir;
}

/** Log the rootless refusal and terminate **through the seam** (exit 1). */
export function refuseNoStateRoot(seams: StateRootSeams = {}): never {
  logger.error(NO_STATE_ROOT);
  return (seams.exit ?? process.exit)(1);
}

/** Entry-point refusal: log and exit 1 when no state root resolves. */
export function requireStateRoot(seams: StateRootSeams = {}): void {
  if (!authDirPath(seams)) refuseNoStateRoot(seams);
}

/** Refuse to deposit credentials through a symlinked prefix (#705). */
function assertNoSymlinkedPrefix(target: string): void {
  let current = path.resolve(target);
  for (;;) {
    try {
      if (fs.lstatSync(current).isSymbolicLink()) {
        throw new Error(
          `WhatsApp state root contains a symbolic link (${current}); refusing to move credentials there`,
        );
      }
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
    }
    const parent = path.dirname(current);
    if (parent === current) return;
    current = parent;
  }
}

/**
 * Adopt a pre-#705 credential directory, once, by moving it.
 *
 * The move is a `rename` of the exact directory the gateway used to read, so the
 * session survives. It is skipped when the state root already holds credentials
 * (never deleted: the legacy directory is the operator's data) and retried on
 * every start while a legacy session exists but the new root has none — so an
 * interrupted or cross-filesystem migration is never silently lost.
 */
export function adoptLegacyAuthDir(seams: StateRootSeams = {}): void {
  const target = authDirPath(seams);
  const legacy = legacyAuthDirPath(seams);
  if (!target || !legacy || legacy === target) return;
  if (!hasCredentials(legacy, seams) || hasCredentials(target, seams)) return;
  // A symlinked prefix is a security condition, not a transient failure: refuse
  // loudly (the gateway exits) instead of depositing credentials wherever the
  // link points. It runs before the credential directory is created or moved.
  assertNoSymlinkedPrefix(path.dirname(target));
  try {
    fs.mkdirSync(path.dirname(target), { recursive: true, mode: 0o700 });
    // `rename` cannot replace an EXISTING directory on Windows (EPERM), and the
    // empty `whatsapp-auth` directory a previous start created is exactly that
    // case - `hasCredentials(target)` above already proved it holds no session.
    // Removing it first keeps one adoption path instead of a platform-shaped
    // one: on POSIX the rename replaced it anyway. `rmdir` refuses a non-empty
    // directory, so anything with content in it is still left alone and the
    // rename fails into the report below.
    try {
      fs.rmdirSync(target);
    } catch {
      /* absent, or not empty: the rename below is the one that decides */
    }
    (seams.rename ?? fs.renameSync)(legacy, target);
    warn(
      seams,
      `Adopted the WhatsApp credentials from ${legacy} into the state root (${target}).`,
    );
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code !== "EXDEV") {
      warn(
        seams,
        `Could not move the WhatsApp credentials from ${legacy} into ${target} (${
          code ?? String(err)
        }); the legacy files are left where they are — if another gateway
          process adopted them first, this is harmless.`,
      );
      return;
    }
    warn(
      seams,
      `WhatsApp credentials are still at ${legacy}, on another filesystem from the state root (${target}), so they cannot be moved automatically. Re-link the device and remove the stale entry in WhatsApp -> Linked devices, or move the files inside ${legacy} into ${target}/ by hand and restart.`,
    );
  }
}

/**
 * The whole start-of-run sequence for the state root: refuse a rootless host,
 * adopt a pre-#705 credential directory once, and point the logger at the file
 * `/gateway` reports (#705). Returns that log path, or `null` when unavailable.
 */
export function prepareStateRoot(seams: StateRootSeams = {}): string | null {
  // The log file is opened *first*: the refusal and the adoption notices below
  // are the ones an operator must be able to find afterwards, and `setLogFile`
  // is what puts them in the file `/gateway` reports.
  const file = enableFileLogging(seams);
  requireStateRoot(seams);
  adoptLegacyAuthDir(seams);
  return file;
}

/** Write the pid file `0600` (it names the phone number and the session id). */
export function writePidFileAt(file: string, data: object): void {
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    // `mode` applies only at creation, so a pid file written by an older release
    // is still 0644: tighten it *before* the new content (pid, phone number,
    // session id) is written, rather than exposing it for the length of a write.
    if (fs.existsSync(file)) fs.chmodSync(file, 0o600);
    fs.writeFileSync(file, JSON.stringify(data, null, 2), { mode: 0o600 });
    logger.info(`PID file written: ${file}`);
  } catch (err) {
    logger.warn(`Failed to write PID file ${file}: ${String(err)}`);
  }
}

/** Remove the pid file, ignoring one that is already gone. */
export function removePidFileAt(file: string): void {
  try {
    fs.unlinkSync(file);
  } catch {
    /* ignore */
  }
}

/** Open `<state root>/logs/kervan-whatsapp.log` for logging and return it. */
export function enableFileLogging(seams: StateRootSeams = {}): string | null {
  const file = logFilePath(seams);
  if (!file) return null;
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    (seams.logSink ?? setLogFile)(file);
    return file;
  } catch (err) {
    warn(seams, `Could not open ${file} for logging: ${String(err)}`);
    return null;
  }
}

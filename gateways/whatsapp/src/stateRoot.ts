/**
 * State-root paths for the WhatsApp gateway (#669).
 *
 * Three kinds of state used to be joined onto `os.homedir()` by hand: the pid
 * file, the reported log path, and — the one that matters — the linked-device
 * **credentials** in `whatsapp-auth/`. That split `/whatsapp` from a relocated
 * `KERVAN_HOME`, let a root that the daemon never uses hold the session, and
 * resolved through the passwd entry when `HOME` was unset rather than the env
 * the rest of kervan reads.
 *
 * All three now come from the shared resolver. Credentials already written by a
 * pre-#669 release still live in the real home, so `requireAuthDir()` adopts
 * them once, by moving the directory into the state root — the same bytes the
 * gateway would have read before, so no operator has to re-link a device.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { createLogger } from "kervan-ipc/logger";
import { kervanHomeOpt, kervanUserHomeOpt } from "kervan-ipc/config";

const logger = createLogger("whatsapp");

/** Directory (under the state root) holding the Baileys credential files. */
export const AUTH_DIR_NAME = "whatsapp-auth";

/** Test seams: the two resolvers, the termination hook and the notice sink. */
export interface StateRootSeams {
  /** State root (`KERVAN_HOME` else `~/.kervan`); default `kervanHomeOpt()`. */
  resolve?: () => string | null;
  /** The operator's real home, for pre-#669 adoption; default `kervanUserHomeOpt()`. */
  userHome?: () => string | null;
  exit?: (code: number) => never;
  warn?: (line: string) => void;
  /** Filesystem seam for the adoption move (tests simulate `EXDEV`). */
  rename?: (from: string, to: string) => void;
}

const root = (seams: StateRootSeams) => (seams.resolve ?? kervanHomeOpt)();
const home = (seams: StateRootSeams) => (seams.userHome ?? kervanUserHomeOpt)();
const warn = (seams: StateRootSeams, line: string) =>
  (seams.warn ?? ((l: string) => logger.warn(l)))(line);

/** `<state root>/whatsapp-gateway.pid`, or `null` when no state root resolves. */
export function pidFilePath(seams: StateRootSeams = {}): string | null {
  const dir = root(seams);
  return dir ? path.join(dir, "whatsapp-gateway.pid") : null;
}

/** `<state root>/logs/kervan-whatsapp.log`, or `null` with no state root. */
export function logFilePath(seams: StateRootSeams = {}): string | null {
  const dir = root(seams);
  return dir ? path.join(dir, "logs", "kervan-whatsapp.log") : null;
}

/** `<state root>/whatsapp-auth`, or `null` when no state root resolves. */
export function authDirPath(seams: StateRootSeams = {}): string | null {
  const dir = root(seams);
  return dir ? path.join(dir, AUTH_DIR_NAME) : null;
}

/** Where a pre-#669 release kept the credentials: `<real home>/.kervan/…`. */
export function legacyAuthDirPath(seams: StateRootSeams = {}): string | null {
  const realHome = home(seams);
  return realHome ? path.join(realHome, ".kervan", AUTH_DIR_NAME) : null;
}

/** Refuse to run rootless: the pid file, the log dir and the credentials all
 * live under the state root, so a fallback would be a directory any local
 * process can pre-create with symlinks. */
function refuse(seams: StateRootSeams): never {
  logger.error(
    "No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so the WhatsApp gateway has nowhere to keep its pid file, logs and credentials. Set KERVAN_HOME or HOME and retry.",
  );
  return (seams.exit ?? process.exit)(1);
}

export function requirePidFile(seams: StateRootSeams = {}): string {
  return pidFilePath(seams) ?? refuse(seams);
}

export function requireLogFile(seams: StateRootSeams = {}): string {
  return logFilePath(seams) ?? refuse(seams);
}

/**
 * The credential directory, adopting a pre-#669 one on the way.
 *
 * Adoption is a `rename` of the exact directory the gateway used to read, so the
 * session survives the move. It is skipped when the destination already exists
 * (the state root wins; the legacy directory is never deleted) and reported
 * loudly when the two roots are on different filesystems — there the operator
 * has to re-link or move it by hand, and we do NOT fall back to the legacy path,
 * because two credential roots would silently split the session.
 */
export function requireAuthDir(seams: StateRootSeams = {}): string {
  const target = authDirPath(seams);
  if (!target) refuse(seams);
  const legacy = legacyAuthDirPath(seams);
  if (!legacy || legacy === target) return target;
  if (fs.existsSync(target) || !fs.existsSync(legacy)) return target;
  try {
    fs.mkdirSync(path.dirname(target), { recursive: true });
    (seams.rename ?? fs.renameSync)(legacy, target);
    warn(
      seams,
      `Adopted the WhatsApp credentials from ${legacy} into the state root (${target}).`,
    );
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code !== "EXDEV") throw err;
    warn(
      seams,
      `WhatsApp credentials are still at ${legacy}, outside the state root and on another filesystem, so they cannot be moved automatically. Re-link the device, or move ${AUTH_DIR_NAME}/ by hand and restart.`,
    );
  }
  return target;
}

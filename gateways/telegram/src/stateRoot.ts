/**
 * State-root paths for the Telegram gateway (#669).
 *
 * The pid file used to be a hardcoded `os.homedir()`/`.kervan` join, which split
 * `/telegram start|stop` from a relocated `KERVAN_HOME` and dropped the pid
 * somewhere the feed and config never look. It now hangs off the same resolver
 * the daemon, the CLI and the escalation feed use; with no root there is nowhere
 * to record a pid, so the gateway refuses to run instead of inventing one.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { createLogger } from "kervan-ipc";
import { kervanHomeOpt } from "./config.js";

const logger = createLogger("telegram");

/** Test seams: the resolver and the termination hook, both injectable. */
export interface StateRootSeams {
  resolve?: () => string | null;
  exit?: (code: number) => never;
}

/** `<state root>/telegram-gateway.pid`, or `null` when no state root resolves. */
export function pidFilePath(seams: StateRootSeams = {}): string | null {
  const root = (seams.resolve ?? kervanHomeOpt)();
  return root ? path.join(root, "telegram-gateway.pid") : null;
}

/**
 * The pid path, or a refusal that ends the process: the pid file, the escalation
 * feed and `config.json` all live under the state root, so a rootless gateway
 * would run blind.
 */
export function requirePidFile(seams: StateRootSeams = {}): string {
  const file = pidFilePath(seams);
  if (file) return file;
  logger.error(
    "No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so the gateway has nowhere to record its pid file. Set KERVAN_HOME or HOME and retry.",
  );
  return (seams.exit ?? process.exit)(1);
}

/** Record this process as the gateway, beside the state the daemon writes. */
export function recordPidFile(
  data: Record<string, unknown>,
  seams: StateRootSeams = {},
): void {
  const file = requirePidFile(seams);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(data, null, 2));
  logger.info(`PID file: ${file}`);
}

/** Remove the pid file on shutdown; an already-gone file is not an error. */
export function unlinkPidFile(seams: StateRootSeams = {}): void {
  const file = pidFilePath(seams);
  if (!file) return;
  try {
    fs.unlinkSync(file);
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") {
      logger.warn(`Could not remove pid file ${file}: ${String(err)}`);
    }
  }
}

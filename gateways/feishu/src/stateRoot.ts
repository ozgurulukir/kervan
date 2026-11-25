/**
 * State-root paths for the Feishu gateway (#669).
 *
 * The pid file and the log directory used to be `HOME || "/tmp"` joins, so a
 * gateway started without `HOME` (systemd, cron, `env -i`) wrote
 * `/tmp/.kervan-feishu.pid` and `/tmp/.kervan/logs/` — a directory any local
 * process can pre-create with symlinks, and the exact fallback `brand_home`
 * removed. Both now hang off the shared resolver; with no root there is nowhere
 * to record them, so the gateway refuses to start.
 */
import * as path from "node:path";
import { kervanHomeOpt } from "kervan-ipc/config";

/** Fixed log file name inside the state root's `logs/` directory. */
export const LOG_FILE_NAME = "kervan-feishu.log";

/** Test seams: the resolver and the termination hook, both injectable. */
export interface StateRootSeams {
  resolve?: () => string | null;
  exit?: (code: number) => never;
}

/** `<state root>/feishu-gateway.pid`, or `null` when no state root resolves. */
export function pidFilePath(seams: StateRootSeams = {}): string | null {
  const root = (seams.resolve ?? kervanHomeOpt)();
  return root ? path.join(root, "feishu-gateway.pid") : null;
}

/** `<state root>/logs/kervan-feishu.log`, or `null` with no state root. */
export function logFilePath(seams: StateRootSeams = {}): string | null {
  const root = (seams.resolve ?? kervanHomeOpt)();
  return root ? path.join(root, "logs", LOG_FILE_NAME) : null;
}

/**
 * Refuse to run with no state root: the pid file, the logs and `config.json`
 * all live under it, so a rootless gateway would run blind — and any fallback
 * it invented would be writable by any local process.
 */
export function requireStateRoot(
  log: (line: string) => void,
  seams: StateRootSeams = {},
): void {
  // Both derived paths, not just the pid: a drift that nulls only the log path
  // must be caught here too.
  if (pidFilePath(seams) && logFilePath(seams)) return;
  log(
    "No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so the Feishu gateway has nowhere to keep its pid file and logs. Set KERVAN_HOME or HOME and retry.",
  );
  (seams.exit ?? process.exit)(1);
}

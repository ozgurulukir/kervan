/**
 * Hardened daemon-stop escalation target (issue #1192).
 *
 * The old command read raw JSON from a shared tempdir and signalled whatever
 * `pid` it found. This module only returns a pid after the same assertions
 * discovery uses (`validateDaemonMeta`, `metaFileTrustworthy`) AND the pid's
 * `/proc` cmdline identifies a Kervan daemon. Where `/proc` is absent the
 * graceful RPC is the only path: no blind kill. All inputs are injectable so
 * tests can plant a meta file and a fake pid/uid in a tempdir.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { getSocketDir } from "../platform.js";
import { metaFileTrustworthy, validateDaemonMeta } from "../daemonMeta.js";

export interface DaemonStopProbeOptions {
  socketDir?: string;
  platform?: NodeJS.Platform;
  procRoot?: string;
  lstat?: (p: string) => fs.Stats;
  /** Trusted uid for the meta-file ownership check; defaults to process.getuid(). */
  currentUid?: number;
  readFile?: (p: string) => string;
  readDir?: (p: string) => string[];
}

/** POSIX-only identity check; fails closed where no `/proc` exists. */
export function daemonCmdlineVerified(
  pid: number,
  options: DaemonStopProbeOptions = {},
): boolean {
  if ((options.platform ?? process.platform) !== "linux") return false;
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    const root = options.procRoot ?? path.join(path.sep, "proc");
    const read =
      options.readFile ?? ((p: string) => fs.readFileSync(p, "utf-8"));
    const cmdline = read(path.join(root, String(pid), "cmdline"));
    // Match argv[0] by basename and --daemon as an exact argument: a
    // substring search would accept `cat /opt/kervan-core/config` (#1192 review).
    const argv = cmdline.split("\0").filter(Boolean);
    const executable = path.basename(argv[0] ?? "");
    return (
      executable === "kervan-core" ||
      (executable === "kervan" && argv.includes("--daemon"))
    );
  } catch {
    return false;
  }
}

/** Validated, identity-checked daemon pid for `socketPath`, else `null`. */
export function stopPidForSocket(
  socketPath: string,
  options: DaemonStopProbeOptions = {},
): number | null {
  const dir = options.socketDir ?? getSocketDir();
  const readDir = options.readDir ?? ((p: string) => fs.readdirSync(p));
  const readFile =
    options.readFile ?? ((p: string) => fs.readFileSync(p, "utf-8"));
  let files: string[];
  try {
    files = readDir(dir);
  } catch {
    return null;
  }
  for (const file of files) {
    if (!file.endsWith(".json")) continue;
    const metaPath = path.join(dir, file);
    try {
      if (!metaFileTrustworthy(metaPath, options.lstat, options.currentUid))
        continue;
      const meta = validateDaemonMeta(JSON.parse(readFile(metaPath)));
      if (!meta || meta.socket !== socketPath) continue;
      if (!daemonCmdlineVerified(meta.pid, options)) continue;
      return meta.pid;
    } catch {
      /* skip invalid metadata; never signal an unidentified pid */
    }
  }
  return null;
}

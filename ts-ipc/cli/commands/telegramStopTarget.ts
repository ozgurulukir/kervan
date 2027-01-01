/**
 * Strict `/telegram stop` identity check (issue #1522).
 *
 * The old inline check accepted any `/proc/<pid>/cmdline` merely containing
 * the substrings "telegram" or "gateway", so a stale pidfile whose pid was
 * recycled to e.g. `node /srv/app/gateway.js` passed and received SIGTERM.
 * This mirrors `cli/daemonStopTarget.ts`: parse argv (NUL-separated) and
 * require an exact match — argv[0] must be a JS runtime (or tsx), and some
 * later bare-path argument must be exactly `gateway.ts`/`gateway.js`
 * under an exact `telegram`/`kervan-telegram` path segment. A flag-form
 * argument (`--script=<path>`) never qualifies — the gateway is spawned
 * as a bare positional path.
 *
 * On non-Linux hosts there is no `/proc` cmdline to verify against, so this
 * returns `true` — the caller keeps the pre-existing non-Linux behavior and
 * never signals based on a substring. All inputs are injectable so tests can
 * plant a fake `/proc/<pid>/cmdline` in a tempdir.
 */
import * as fs from "node:fs";
import * as path from "node:path";

export interface TelegramStopProbeOptions {
  platform?: NodeJS.Platform;
  procRoot?: string;
  readFile?: (p: string) => string;
}

const RUNTIMES = new Set(["node", "tsx", "bun"]);

function isGatewayScriptArg(arg: string): boolean {
  // Bare script path only: a flag value (`--script=<path>`) or flag must
  // never identify the gateway. The spawn passes the script as a bare
  // positional argument.
  if (arg.startsWith("-") || arg.includes("=")) return false;
  const segments = arg.split(/[\\/]+/).filter(Boolean);
  const base = segments[segments.length - 1] ?? "";
  if (base !== "gateway.ts" && base !== "gateway.js") return false;
  return segments.some(
    (seg) => seg === "telegram" || seg === "kervan-telegram",
  );
}

/**
 * True when `pid`'s cmdline identifies the Telegram gateway script.
 * Fails closed on Linux (unreadable cmdline, bad pid, non-gateway argv);
 * defers to the caller off Linux, where no cmdline check exists.
 */
export function telegramGatewayCmdlineVerified(
  pid: number,
  options: TelegramStopProbeOptions = {},
): boolean {
  if ((options.platform ?? process.platform) !== "linux") return true;
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    const root = options.procRoot ?? path.join(path.sep, "proc");
    const read =
      options.readFile ?? ((p: string) => fs.readFileSync(p, "utf-8"));
    const cmdline = read(path.join(root, String(pid), "cmdline"));
    const argv = cmdline
      .split("\0")
      .filter(Boolean)
      .map((a) => a.trim());
    const executable = path.basename(argv[0] ?? "");
    if (!RUNTIMES.has(executable)) return false;
    return argv.slice(1).some(isGatewayScriptArg);
  } catch {
    return false;
  }
}

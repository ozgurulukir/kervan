/**
 * Gateway build identity + half-upgrade detection (#952).
 *
 * An in-place update replaces `src/` on disk while a long-running `kervan-web`
 * keeps the modules it loaded at spawn: it then serves `public/*.js` fresh
 * from disk while enforcing admission rules compiled into its old modules.
 * Closing that gap takes one identity answer plus an ongoing check: WHICH
 * build is running (logged beside the allowed roots), and whether any `src/`
 * module is newer than the running process — checked at startup (it can only
 * see an update that landed between spawn and boot) and re-checked on a
 * 60-second watch so an update landing mid-run is named within one interval.
 */
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";

/** How many newer files one warning names before folding the rest into a count. */
const MAX_NAMED_FILES = 8;

/**
 * How often the staleness watch re-checks `src/` (see
 * {@link startStalenessWatch}). Frequent enough that an update landing
 * mid-run is named within a minute, rare enough to be invisible.
 */
const STALENESS_CHECK_INTERVAL_MS = 60_000;

/** The process start instant, as the staleness comparisons see it. */
function processStartMs(): number {
  return Date.now() - process.uptime() * 1000;
}

/** The shared "STALE GATEWAY" warning body for a newer-module list. */
function stalenessWarning(srcDir: string, newer: string[]): string {
  const named = newer
    .slice(0, MAX_NAMED_FILES)
    .map((file) => path.relative(srcDir, file));
  const rest = newer.length - named.length;
  const more = rest > 0 ? ` (+${rest} more)` : "";
  return (
    `STALE GATEWAY: ${newer.length} src module(s) newer than this process ` +
    `(started ${new Date(processStartMs()).toISOString()}): ${named.join(", ")}${more}. ` +
    "Loaded its modules at spawn — restart kervan-web to pick them up."
  );
}

/** The directory containing the module at `importMetaUrl`. */
export function moduleDir(importMetaUrl: string): string {
  return path.dirname(fileURLToPath(importMetaUrl));
}

/** The nearest `package.json` `version` walking up from `startDir`, else `null`. */
export function nearestPackageVersion(startDir: string): string | null {
  let dir = startDir;
  for (;;) {
    try {
      const parsed = JSON.parse(
        fs.readFileSync(path.join(dir, "package.json"), "utf-8"),
      ) as { version?: unknown };
      if (typeof parsed.version === "string" && parsed.version !== "") {
        return parsed.version;
      }
    } catch {
      // Missing or unreadable package.json: keep walking up.
    }
    const parent = path.dirname(dir);
    if (parent === dir) return null;
    dir = parent;
  }
}

/** The startup log line pairing the build with its start time (#952). */
export function buildIdentityLine(
  importMetaUrl: string,
  startedAt: Date = new Date(),
): string {
  const version = nearestPackageVersion(moduleDir(importMetaUrl)) ?? "unknown";
  return `kervan-web build ${version}, started ${startedAt.toISOString()}`;
}

/**
 * `.ts` files under `srcDir` (recursive) whose `mtimeMs` is newer than
 * `processStartMs`, as absolute paths sorted for stable output. Unreadable
 * directories and vanished files are skipped: a diagnostic, never a startup
 * failure.
 */
export function newerModules(srcDir: string, processStartMs: number): string[] {
  const found: string[] = [];
  const walk = (dir: string): void => {
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile() && entry.name.endsWith(".ts")) {
        try {
          if (fs.statSync(full).mtimeMs > processStartMs) found.push(full);
        } catch {
          // Vanished between readdir and stat: not newer, then.
        }
      }
    }
  };
  walk(srcDir);
  return found.sort();
}

/**
 * Loud warning when any `src/` module postdates the running process: the
 * process is serving a half-upgrade and only a restart loads the new modules
 * (#952). Called once at startup (it can then only see the update landed
 * between spawn and boot) and re-run on every staleness-watch tick.
 */
export function warnIfModulesNewerThanProcessStart(
  srcDir: string,
  warn: (message: string) => void,
): void {
  const newer = newerModules(srcDir, processStartMs());
  if (newer.length === 0) return;
  warn(stalenessWarning(srcDir, newer));
}

/**
 * Keep checking `src/` while the gateway runs (#952 review): an in-place
 * update lands on disk AFTER spawn, so a startup-only check can never
 * observe the half-upgrade it exists to name. Every interval the newer-file
 * set is recomputed and the warning fires when the set CHANGES — a stale
 * state warns once per change, not once per tick, so a quiet gateway logs
 * nothing and an updated one is named within one interval. The timer is
 * unref'd, so it never keeps the process alive; the returned stopper cancels
 * it (tests).
 */
export function startStalenessWatch(
  srcDir: string,
  warn: (message: string) => void,
  intervalMs: number = STALENESS_CHECK_INTERVAL_MS,
): () => void {
  let lastSignature: string | null = null;
  const timer = setInterval(() => {
    const newer = newerModules(srcDir, processStartMs());
    if (newer.length === 0) return;
    const signature = newer.join("\u0000");
    if (signature === lastSignature) return;
    lastSignature = signature;
    warn(stalenessWarning(srcDir, newer));
  }, intervalMs);
  timer.unref?.();
  return () => clearInterval(timer);
}

/**
 * The one startup call the gateway makes (#952): log the build identity,
 * check for modules newer than this process, and start the periodic
 * staleness watch — one line of wiring in `server.ts`, beside the
 * allowed-roots log.
 */
export function logStartupIdentity(
  importMetaUrl: string,
  info: (message: string) => void,
  warn: (message: string) => void,
): void {
  info(buildIdentityLine(importMetaUrl));
  const srcDir = moduleDir(importMetaUrl);
  warnIfModulesNewerThanProcessStart(srcDir, warn);
  startStalenessWatch(srcDir, warn);
}

/**
 * Brand single source of truth (ADR #228).
 *
 * Every identity-bearing constant lives here; consumers derive their strings
 * from these values, so a future rename is a one-file edit.
 */
import * as path from "node:path";

/** Product brand name. */
export const BRAND_NAME = "kervan";

/** Per-user home directory name (under `$HOME`/`$USERPROFILE`). */
export const HOME_DIR_NAME = ".kervan";

/** Prefix for every brand-owned environment variable. */
export const ENV_PREFIX = "KERVAN_";

/** Fixed IPC socket file name (Linux: flat under `$XDG_RUNTIME_DIR`). */
export const SOCKET_NAME = "kervan.sock";

/**
 * Builds a brand-namespaced environment variable name:
 * `brandEnv("HOME")` resolves to `KERVAN_HOME`.
 */
export function brandEnv(name: string): string {
  return `${ENV_PREFIX}${name}`;
}

/**
 * State-root resolver — the TypeScript half of `brand_home::home_opt()` (#669).
 *
 * The `KERVAN_HOME` override when set (trimmed; blank falls through — issue
 * #181 semantics), else `HOME_DIR_NAME` under the user home (`HOME`, else
 * `USERPROFILE`), else `null`.
 *
 * Deliberately env-only and `Option`-shaped: `os.homedir()` would read the
 * passwd entry and resolve a root the Rust daemon does not use, and no
 * `.`-relative fallback exists — a caller that cannot express "no root" must
 * refuse, because `./.kervan` is a directory any local process can pre-create
 * with symlinks.
 */
export function brandHomeOpt(): string | null {
  const override = process.env[brandEnv("HOME")]?.trim();
  if (override) return override;
  const home = process.env.HOME?.trim() || process.env.USERPROFILE?.trim();
  return home ? path.join(home, HOME_DIR_NAME) : null;
}

/**
 * The operator's **real** user home — `brandHomeOpt()` without the
 * `KERVAN_HOME` override (#669), the TS half of `brand_home::user_home_opt()`.
 *
 * Only two kinds of caller need this instead of the state root: guards that
 * protect the operator's own tree (`$HOME/.ssh` stays theirs however kervan is
 * relocated) and one-time adoption of state written by a pre-#669 release,
 * which by definition lived in the real home.
 */
export function brandUserHomeOpt(): string | null {
  return process.env.HOME?.trim() || process.env.USERPROFILE?.trim() || null;
}

/**
 * Expand a leading `~` to the operator's **real** home — `user_home_opt()`
 * semantics, so a relocated `KERVAN_HOME` never retargets it. `null` means the
 * path starts with `~` and no home resolves: there is nothing to expand it to,
 * and leaving it as a cwd-relative literal would let the cwd define `~`.
 */
export function expandTilde(p: string, home: string | null): string | null {
  if (!p.startsWith("~")) return p;
  // Only a bare `~` means the operator's home. `~someone` is not supported: it
  // must be refused rather than silently become `<home>someone/...`.
  if (p.length > 1 && p[1] !== "/" && p[1] !== path.sep) return null;
  return home ? path.join(home, p.slice(1)) : null;
}

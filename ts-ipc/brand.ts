/**
 * Brand single source of truth (ADR #228).
 *
 * Every identity-bearing constant lives here; consumers derive their strings
 * from these values, so a future rename is a one-file edit.
 */
import * as os from "node:os";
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
 * Brand home root: the `KERVAN_HOME` override when set (trimmed; blank
 * falls through — issue #181 semantics, mirrored by the Rust
 * `brand_home::home_opt()` resolver), else `HOME_DIR_NAME` under the user home.
 */
export function brandHome(): string {
  const envHome = process.env[brandEnv("HOME")]?.trim();
  if (envHome) return envHome;
  const home =
    process.env.HOME || process.env.USERPROFILE || os.homedir() || ".";
  return path.join(home, HOME_DIR_NAME);
}

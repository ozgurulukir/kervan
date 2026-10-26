/**
 * Brand single source of truth (rebrand Phase A, ADR #228).
 *
 * Phase A pins the CURRENT brand values — every constant below carries the
 * "baoclaw" string and every consumer renders byte-identical output. Phase B
 * flips the values in THIS FILE only. Raw brand literals outside this module
 * that were not rewired are marked `// brand-literal (Phase B)` at their
 * site (audit §3); the gateway env reads are the known Phase B remainder.
 */
import * as os from "node:os";
import * as path from "node:path";

/** Product brand name. */
export const BRAND_NAME = "baoclaw";

/** Per-user home directory name (under `$HOME`/`$USERPROFILE`). */
export const HOME_DIR_NAME = ".baoclaw";

/** Prefix for every brand-owned environment variable. */
export const ENV_PREFIX = "BAOCLAW_";

/** Fixed IPC socket file name (Linux: flat under `$XDG_RUNTIME_DIR`). */
export const SOCKET_NAME = "baoclaw.sock";

/**
 * Builds a brand-namespaced environment variable name:
 * `brandEnv("HOME")` resolves to `BAOCLAW_HOME`.
 */
export function brandEnv(name: string): string {
  return `${ENV_PREFIX}${name}`;
}

/**
 * Brand home root: the `BAOCLAW_HOME` override when set (trimmed; blank
 * falls through — issue #181 semantics, mirrored by the Rust
 * `brand::home()` helper), else `HOME_DIR_NAME` under the user home.
 */
export function brandHome(): string {
  const envHome = process.env[brandEnv("HOME")]?.trim();
  if (envHome) return envHome;
  const home =
    process.env.HOME || process.env.USERPROFILE || os.homedir() || ".";
  return path.join(home, HOME_DIR_NAME);
}

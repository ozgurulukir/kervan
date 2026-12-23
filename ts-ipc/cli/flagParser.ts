/** Shared CLI flag-token helpers (#1289). */

/** True for tokens that look like flags (`-h`, `--json`), except bare `-` and negative numbers. */
export function isFlagLike(token: string): boolean {
  return token.startsWith("-") && token !== "-" && !/^-\d/.test(token);
}

/** Split `--flag=value` into `[flag, value]`; otherwise `[token, undefined]`. */
export function splitFlagEq(token: string): [string, string | undefined] {
  const eq = token.indexOf("=");
  return eq === -1
    ? [token, undefined]
    : [token.slice(0, eq), token.slice(eq + 1)];
}

/**
 * Strict positive-integer parse shared by CLI flag parsers (#1308): only
 * decimal digits (no sign, exponent, decimal point, or whitespace), a safe
 * integer, and >= 1. Returns null instead of throwing so callers keep their
 * own error shape (onboard returns `{error}`, telemetry throws).
 */
export function parsePositiveInt(raw: string): number | null {
  if (!/^\d+$/.test(raw)) return null;
  const n = Number(raw);
  return Number.isSafeInteger(n) && n >= 1 ? n : null;
}

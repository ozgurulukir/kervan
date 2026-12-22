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

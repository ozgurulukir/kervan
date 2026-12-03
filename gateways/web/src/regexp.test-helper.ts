/**
 * One canonical regex escaper for the source-audit tests.
 *
 * Every `new RegExp(<value from a file or a cwd>)` in `gateways/web/src` builds
 * a pattern out of text the test did not write, so the escaper has to be total:
 * escaping only the metacharacters a particular call site happens to expect
 * leaves the rest live, and a partial escape is exactly what CodeQL reports as
 * js/incomplete-sanitization (a backslash left unescaped turns the next
 * character into an escape).
 */
export const escapeRegExp = (value: string): string =>
  value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

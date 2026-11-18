/**
 * Shared secret-masking helpers (#465).
 *
 * Single source of truth for every surface that renders a credential to a
 * human (config show/set, onboard, /model, doctor): one mask shape, one
 * reveal budget, one value-shape detector. Three diverged copies previously
 * revealed up to eight of nine characters and short-circuited on the mask
 * marker, letting a secret containing `****` bypass masking entirely.
 *
 * Masking is length-preserving star fill: `maskSecret(maskSecret(x))` is
 * byte-identical to `maskSecret(x)` WITHOUT ever checking for the marker —
 * the stars are re-filled on every call, so a literal `****` inside a secret
 * is masked like any other character.
 */

const MASK_CHAR = "*";
/** Characters revealed per side; 4 total, and only for values >= 12 chars. */
const REVEAL_CHARS = 2;
/** Values shorter than this render as a full mask (a 9-char secret does). */
const REVEAL_MIN_LENGTH = 12;

/**
 * Mask a credential for display. At most 4 characters (2 per side) are
 * revealed, and only when the value has at least 12 characters; anything
 * shorter renders as a full-length star mask. Idempotent by construction.
 */
export function maskSecret(value: string): string {
  if (!value) return value;
  const length = value.length;
  if (length < REVEAL_MIN_LENGTH) return MASK_CHAR.repeat(length);
  return (
    value.slice(0, REVEAL_CHARS) +
    MASK_CHAR.repeat(length - 2 * REVEAL_CHARS) +
    value.slice(length - REVEAL_CHARS)
  );
}

/** Keys whose string values are always masked, by property name. */
export function isSecretKey(key: string): boolean {
  const lower = key.toLowerCase();
  return (
    lower.includes("api_key") ||
    lower.includes("apikey") ||
    lower.includes("api-key") ||
    lower.includes("token") ||
    lower.includes("secret") ||
    lower.includes("password")
  );
}

/**
 * Value shapes that are credentials regardless of the property they sit
 * under (provider keys, JWTs, chat bot tokens, long hex, URLs carrying
 * embedded basic-auth credentials).
 */
const SECRET_VALUE_SHAPES: RegExp[] = [
  /\bsk-[A-Za-z0-9_-]{16,}/,
  /\bghp_[A-Za-z0-9]{36}/,
  /\bgithub_pat_[A-Za-z0-9_]{22,}/,
  /\bxox[abprs]-[A-Za-z0-9_-]{10,}/,
  /\bAKIA[0-9A-Z]{16}\b/,
  /\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+/, // JWT
  /\b\d{8,10}:[A-Za-z0-9_-]{30,}\b/, // chat bot token
  /\b[0-9a-f]{32,}\b/i, // long hex digest / token
  /[a-z][a-z0-9+.-]*:\/\/[^\s:/@]+:[^\s/@]+/i, // URL with user:pass
];

export function looksLikeSecret(value: string): boolean {
  return SECRET_VALUE_SHAPES.some((shape) => shape.test(value));
}

/**
 * Deep-mask a configuration tree. A string under a secret-named key (or
 * inside an array under one) is always masked; a string under any other key
 * is masked when the VALUE itself matches a credential shape, so a token
 * carried inside a URL or a misnamed field still never reaches the terminal
 * (#465).
 */
export function maskSecretValues(value: unknown): unknown {
  function traverse(item: unknown, key: string | null): unknown {
    if (typeof item === "string") {
      const byName = key !== null && isSecretKey(key);
      return byName || looksLikeSecret(item) ? maskSecret(item) : item;
    }
    if (item === null || typeof item !== "object") return item;
    if (Array.isArray(item)) return item.map((entry) => traverse(entry, key));
    const cloned: Record<string, unknown> = {};
    for (const [entryKey, val] of Object.entries(item)) {
      cloned[entryKey] = traverse(val, entryKey);
    }
    return cloned;
  }

  // A bare string has no key context: only the value shape can decide.
  return traverse(value, null);
}

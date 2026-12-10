/**
 * Terminal escape-sequence sanitizer for untrusted CLI & TUI render input (#464, #530).
 *
 * Assistant text, reasoning, tool names/output, history and permission previews can all
 * be influenced by content the agent merely read (a web page, a file, an MCP
 * result, a peer payload). Rendered raw, those strings can set the clipboard
 * (OSC 52), forge hyperlinks (OSC 8), or clear/redraw the screen and fake a
 * permission prompt (CSI). Strip everything except newline and tab at the
 * render boundary.
 *
 * One shared implementation is used by CLI and TUI components so there is a single
 * place to audit. Non-string inputs are coerced for primitives and dropped for
 * objects, so a malformed IPC field can never inject an escape sequence.
 */

const ESCAPE_RE = new RegExp(
  [
    // OSC: ESC ] … (BEL | ST). Covers clipboard-set (52), hyperlink (8), title.
    "\\u001b\\][^\\u0007\\u001b]*(?:\\u0007|\\u001b\\\\)?",
    // CSI: ESC [ … final byte 0x40–0x7E. Covers cursor/screen/erase/SGR.
    "\\u001b\\[[0-?]*[ -/]*[@-~]",
    // DCS/APC/PM/SOS: ESC P/X/^/_ … ST.
    "\\u001b[PX^_][^\\u001b]*(?:\\u001b\\\\)?",
    // Other two-character and single-character escapes (charset, save/restore…).
    "\\u001b[ -/]*[0-~]",
    // Lone ESC (e.g. a truncated sequence at the end of the string).
    "\\u001b",
    // C0 controls except newline (0x0A) and tab (0x09), plus DEL.
    "[\\u0000-\\u0008\\u000b-\\u001f\\u007f]",
    // C1 controls (0x80–0x9F), which terminals interpret as 8-bit escapes.
    "[\\u0080-\\u009f]",
  ].join("|"),
  "g",
);

/**
 * Return a string safe to hand to terminal output. Only newline and tab
 * survive from the control-character set; all escape sequences are removed.
 */
export function sanitizeTerminalText(value: unknown): string {
  const text =
    typeof value === "string"
      ? value
      : typeof value === "number" || typeof value === "boolean"
        ? String(value)
        : "";
  return text.replace(ESCAPE_RE, "");
}

/**
 * Display-unsafe characters for peer-controlled identity/detail text
 * (#1011): Cc controls, Zl/Zp line/paragraph separators, and the Cf
 * format-control denylist — bidi embeddings/overrides/isolates
 * (U+202A–U+202E, U+2066–U+2069 via the 2060–206F range), zero-width
 * spaces/joiners (U+200B–200F), ALM (U+061C), BOM, and the tag ranges
 * that conceal text. Mirrors the Rust `alias_sanitize` +
 * `utils::format_control` predicate exactly; keep the ranges in sync
 * with `kervan-core/src/utils/format_control.rs`.
 */
const DISPLAY_UNSAFE_RE =
  /[\u0000-\u001f\u007f-\u009f\u00ad\u0600-\u0605\u061c\u06dd\u070f\u0890-\u0891\u08e2\u180e\u200b-\u200f\u2028\u2029\u202a-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb\u{110bd}\u{110cd}\u{13430}-\u{1343f}\u{1bca0}-\u{1bca3}\u{1d173}-\u{1d17a}\u{e0001}\u{e0020}-\u{e007f}]/gu;

/** Alias display bound, mirroring Rust `MAX_ALIAS_CHARS` (#1004). */
export const MAX_ALIAS_CHARS = 64;

/**
 * Sanitize a peer alias for display: trim, strip display-unsafe
 * characters, fall back to "unknown-node" when nothing survives, and
 * truncate to 64 code points. Mirrors Rust `sanitize_alias` (#1004).
 * Display sites only — storage and matching keep the raw value.
 */
export function sanitizeAlias(alias: string): string {
  // `?? ""` guards a malformed daemon field (null at runtime despite
  // the typed contract) so one bad alias falls back instead of
  // crashing the whole formatter, like sanitizeTerminalText coerces.
  const cleaned = (alias ?? "").trim().replace(DISPLAY_UNSAFE_RE, "");
  if (cleaned === "") return "unknown-node";
  return [...cleaned].slice(0, MAX_ALIAS_CHARS).join("");
}

/**
 * Sanitize daemon/peer detail text for display: strip display-unsafe
 * characters only (no trim, fallback, or truncation). Mirrors Rust
 * `sanitize_detail` (#1004).
 */
export function sanitizeDetail(detail: string): string {
  return (detail ?? "").replace(DISPLAY_UNSAFE_RE, "");
}

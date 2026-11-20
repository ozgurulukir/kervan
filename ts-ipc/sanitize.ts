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

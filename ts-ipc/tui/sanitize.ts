/**
 * Terminal escape-sequence sanitizer for untrusted TUI render input (issue #464, #530).
 * Re-exports the shared terminal sanitizer from ts-ipc/sanitize.ts.
 */
export {
  sanitizeAlias,
  sanitizeDetail,
  sanitizeTerminalText,
} from "../sanitize.js";

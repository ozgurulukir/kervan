import { sanitizeTerminalText } from "./sanitize.js";
import { replaceSmartuiFences } from "../gateway/formatters/smartuiText.js";

/** TUI text pipeline: degrade smartui fences, then strip terminal escape sequences. */
export function renderTuiText(content: string): string {
  return sanitizeTerminalText(replaceSmartuiFences(content));
}

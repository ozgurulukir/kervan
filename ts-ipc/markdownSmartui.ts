import { renderMarkdown } from "./markdownRenderer.js";
import { createSmartuiStreamFilter } from "./gateway/formatters/smartuiStream.js";
import { replaceSmartuiFences } from "./gateway/formatters/smartuiText.js";
import { sanitizeTerminalText } from "./sanitize.js";

/** Render CLI Markdown after degrading non-web smartui fences to text (#889). */
export function renderMarkdownWithSmartui(text: string): string {
  return renderMarkdown(replaceSmartuiFences(text));
}

/** Stream filter for CLI thinking deltas that holds raw smartui fences (#898). */
export function createThinkingStream(
  write: (chunk: string) => void,
  prefix = "",
  suffix = "",
): {
  push: (chunk: string) => void;
  flush: () => void;
} {
  return createSmartuiStreamFilter((out) => {
    const clean = sanitizeTerminalText(out);
    if (clean) write(`${prefix}${clean}${suffix}`);
  });
}

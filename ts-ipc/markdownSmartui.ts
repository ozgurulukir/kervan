import { renderMarkdown } from "./markdownRenderer.js";
import { createSmartuiStreamFilter } from "./gateway/formatters/smartuiStream.js";
import { replaceSmartuiFences } from "./gateway/formatters/smartuiText.js";
import { sanitizeTerminalText } from "./sanitize.js";

/** Render CLI Markdown after degrading non-web smartui fences to text (#889). */
export function renderMarkdownWithSmartui(text: string): string {
  // Sanitize AFTER the smartui conversion (#1502): JSON.parse inside
  // replaceSmartuiFences decodes `\u001b`-style escapes the caller-side
  // sanitizer cannot see, reintroducing raw escape sequences. This also
  // makes the helper safe for callers that never sanitize.
  return renderMarkdown(sanitizeTerminalText(replaceSmartuiFences(text)));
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

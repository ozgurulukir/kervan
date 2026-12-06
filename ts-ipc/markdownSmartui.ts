import { renderMarkdown } from "./markdownRenderer.js";
import { replaceSmartuiFences } from "./gateway/formatters/smartuiText.js";

/** Render CLI Markdown after degrading non-web smartui fences to text (#889). */
export function renderMarkdownWithSmartui(text: string): string {
  return renderMarkdown(replaceSmartuiFences(text));
}

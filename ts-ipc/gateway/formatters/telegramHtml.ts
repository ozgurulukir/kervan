import type { ChannelFormatter } from "./index.js";

/** Escape the four HTML entities Telegram's HTML parse mode requires. */
export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

/**
 * Telegram HTML parse-mode formatter. Every dynamic fragment is escaped
 * before being wrapped in a tag so daemon-sourced text (tool names, diffs,
 * prompts) cannot inject markup into an operator's chat.
 */
export const telegramHtmlFormatter: ChannelFormatter = {
  maxOutputLength: 3800,
  bold(text: string): string {
    return `<b>${escapeHtml(text)}</b>`;
  },
  italic(text: string): string {
    return `<i>${escapeHtml(text)}</i>`;
  },
  code(text: string): string {
    return `<code>${escapeHtml(text)}</code>`;
  },
  codeBlock(text: string, lang = ""): string {
    const cls = lang ? ` class="language-${escapeHtml(lang)}"` : "";
    return `<pre><code${cls}>${escapeHtml(text)}</code></pre>`;
  },
  link(text: string, url: string): string {
    return `<a href="${escapeHtml(url)}">${escapeHtml(text)}</a>`;
  },
  header(text: string): string {
    return `<b>${escapeHtml(text)}</b>`;
  },
  bullet(text: string): string {
    return `• ${escapeHtml(text)}`;
  },
  escape(text: string): string {
    return escapeHtml(text);
  },
  truncate(text: string, maxLength = 3800): string {
    if (text.length <= maxLength) return text;
    const suffix = "\n\n… [truncated]";
    if (maxLength <= suffix.length) {
      return text.slice(0, maxLength);
    }
    return text.slice(0, maxLength - suffix.length) + suffix;
  },
};

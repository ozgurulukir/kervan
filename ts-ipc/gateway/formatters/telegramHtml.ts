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
 * Tags `telegramHtmlFormatter` can legitimately emit in a command reply
 * (`link()` is deliberately excluded — see `sanitizeTelegramHtml`).
 */
const FORMATTER_TAG = /^<\/?(?:b|i|code|pre)>$|^<code class="[^"<>]*">$/;

/**
 * Tag-shaped runs, plus bare `<`, `>` and `&` that are not already part of
 * one of the four entities `escapeHtml` produces.
 */
const TAG_OR_BARE = /<\/?[A-Za-z][^<>]*>|<|>|&(?!amp;|lt;|gt;|quot;)/g;

/**
 * Make a composed command reply safe to send with `parse_mode: "HTML"`.
 *
 * The bridge interpolates daemon-sourced text (history entries, prompts,
 * descriptions, snippets) into its messages *outside* formatter calls, so a
 * well-formed anchor or tag smuggled in from that text would otherwise parse
 * and render as live markup — a spoofable link in the operator's chat (the
 * streaming path escapes everything up front for the same reason, #471).
 * Only the formatter's own tags survive: every other `<...>` run has its
 * brackets escaped so it renders literally, and bare `<`, `>` and `&` are
 * escaped so Telegram's parser never chokes on them (no plain-text fallback
 * for ordinary daemon text). The entities `escapeHtml` generates are left
 * alone — re-encoding them would double-escape the formatter's own output,
 * at the cost of rendering a literal `&lt;`-style sequence in raw text as
 * the character it names.
 */
export function sanitizeTelegramHtml(text: string): string {
  return text.replace(TAG_OR_BARE, (token) =>
    token.startsWith("<") && FORMATTER_TAG.test(token)
      ? token
      : escapeHtml(token),
  );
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

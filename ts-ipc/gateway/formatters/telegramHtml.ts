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
 * Only the formatter's own tags survive, and only as balanced, properly
 * nested pairs: a whitelisted tag from daemon text with no matching close
 * (or a mismatched close crossing another open tag) is escaped too, since
 * Telegram rejects the whole reply over one unbalanced tag. Every other
 * `<...>` run has its brackets escaped so it renders literally, and bare
 * `<`, `>` and `&` are
 * escaped so Telegram's parser never chokes on them (no plain-text fallback
 * for ordinary daemon text). The entities `escapeHtml` generates are left
 * alone — re-encoding them would double-escape the formatter's own output,
 * at the cost of rendering a literal `&lt;`-style sequence in raw text as
 * the character it names.
 */
export function sanitizeTelegramHtml(text: string): string {
  const parts: string[] = [];
  // Open whitelist tags awaiting a matching close, as indices into `parts`
  // plus their tag name. A tag survives only when its matching close is the
  // next pending close (proper nesting) — a lone `<b>` from daemon text has
  // no partner and is escaped like any other non-formatter tag, so Telegram
  // never rejects the whole reply for a missing end tag.
  const open: { name: string; part: number }[] = [];
  let last = 0;
  for (const match of text.matchAll(TAG_OR_BARE)) {
    const token = match[0];
    parts.push(text.slice(last, match.index));
    last = match.index + token.length;
    if (!token.startsWith("<") || !FORMATTER_TAG.test(token)) {
      parts.push(escapeHtml(token));
      continue;
    }
    if (token.startsWith("</")) {
      const name = token.slice(2, -1);
      const top = open[open.length - 1];
      if (top?.name === name) {
        open.pop();
        parts.push(token);
      } else {
        parts.push(escapeHtml(token));
      }
      continue;
    }
    const name = token.slice(1).split(/[\s>]/, 1)[0];
    open.push({ name, part: parts.length });
    parts.push(token);
  }
  parts.push(text.slice(last));
  for (const pending of open) {
    parts[pending.part] = escapeHtml(parts[pending.part]);
  }
  return parts.join("");
}

/** Formatter-shaped tags whose nesting truncate must preserve. */
const TRUNCATE_TAG = /^<\/?(?:b|i|code|pre|a)(?:\s[^<>]*)?>$/;
const TRUNCATE_TOKEN = /<[^<>]*>|&(?:amp|lt|gt|quot);|&|<|[^\s<&]+|\s+/gu;

/**
 * Cut composed HTML at a token boundary and close any still-open tags
 * inside the length budget. Slicing by code unit could split a formatter
 * tag (`<code` …), an entity (`&am…`), or leave the last `<code>`
 * unclosed — Telegram then rejects the whole reply. Formatter tags and
 * entities are therefore atomic tokens, and still-open tags — including
 * ones the input left unbalanced — are closed by the stack pass. Closing
 * tags for the remaining stack are reserved in the budget before each
 * token is taken (tracked incrementally so the scan stays O(n)).
 *
 * Anything else is literal text, not a cut point: a non-formatter tag
 * (`<div>`, `<script>`), a mismatched closer, a lone `<`/`&`, or a `>`
 * is kept as plain text and the scan continues past it, so raw-text
 * callers (e.g. `catalog.ts` truncating a daemon snippet) keep the
 * content after such a run instead of losing the rest of the budget.
 * `sanitizeTelegramHtml` escapes that literal markup downstream.
 * With a very small budget that cannot hold even the closers, the result
 * is the bare suffix: the output is always ≤ maxLength, and balanced
 * whenever it fit at all.
 */
function truncateHtmlText(
  text: string,
  maxLength: number,
  suffix: string,
): string {
  const budget = maxLength - suffix.length;
  if (budget <= 0) return suffix.slice(0, Math.max(0, maxLength));
  const stack: string[] = [];
  let closersLen = 0;
  const closers = (): string =>
    [...stack]
      .reverse()
      .map((name) => `</${name}>`)
      .join("");
  let out = "";
  for (const match of text.matchAll(TRUNCATE_TOKEN)) {
    const token = match[0];
    const isTag = token.startsWith("<");
    const isEntity = token.startsWith("&");
    if (isTag && TRUNCATE_TAG.test(token) && !token.endsWith("/>")) {
      const name = /^<\/?([a-z]+)/.exec(token)?.[1] ?? "";
      if (token.startsWith("</")) {
        if (stack[stack.length - 1] !== name) {
          // Mismatched closer: literal text (sanitizer escapes it), not a
          // cut point — keep scanning so following content survives.
        } else if (
          out.length + token.length + (closersLen - (name.length + 3)) >
          budget
        ) {
          break;
        } else {
          out += token;
          stack.pop();
          closersLen -= name.length + 3;
          continue;
        }
      } else {
        const extra = name.length + 3;
        if (out.length + token.length + closersLen + extra > budget) break;
        out += token;
        stack.push(name);
        closersLen += extra;
        continue;
      }
    } else if (isEntity && token.length > 1) {
      if (out.length + token.length + closersLen > budget) break;
      out += token;
      continue;
    }
    // Plain run (word, whitespace, non-formatter/mismatched tag, lone
    // `<`/`&`). Trim to the budget without ending mid-surrogate-pair.
    const room = budget - closersLen - out.length;
    if (room < token.length) {
      let piece = token.slice(0, Math.max(0, room));
      const code = piece.charCodeAt(piece.length - 1);
      if (code >= 0xd800 && code <= 0xdbff) piece = piece.slice(0, -1);
      out += piece;
      break;
    }
    out += token;
  }
  const result = out + closers() + suffix;
  return result.length <= maxLength
    ? result
    : suffix.slice(0, Math.max(0, maxLength));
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
      return truncateHtmlText(text, maxLength, "");
    }
    return truncateHtmlText(text, maxLength, suffix);
  },
};

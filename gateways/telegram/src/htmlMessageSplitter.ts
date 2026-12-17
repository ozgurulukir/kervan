/**
 * Split already-formatted Telegram HTML at tag/entity boundaries (#1202).
 * Tags are never cut; open tags are closed at each chunk end and reopened at
 * the next chunk start, so formatting survives continuation messages.
 */
const FORMATTER_TAG = /^<\/?(?:b|i|code|pre)(?: class="[^"<>]*")?>$/;
const TOKEN =
  /<\/?(?:b|i|code|pre)(?: class="[^"<>]*")?>|&(?:amp|lt|gt|quot);|[^]/gu;

function tagName(token: string): string | undefined {
  const match = /^<\/?([a-z]+)/.exec(token);
  return match?.[1];
}

function closeTags(stack: readonly string[]): string {
  return [...stack]
    .reverse()
    .map((open) => `</${tagName(open)}>`)
    .join("");
}

/**
 * Fall back to a clean plain-text split when the markup cannot be balanced
 * or a single token cannot fit: content survives, formatting degrades.
 */
function fallback(
  html: string,
  max: number,
  plain: (text: string) => string,
  split: (text: string, max: number) => string[],
): string[] {
  return split(plain(html), max);
}

export function splitHtmlMessage(
  html: string,
  max = 4096,
  deps: {
    plain: (text: string) => string;
    split: (text: string, max: number) => string[];
  } = { plain: (s) => s, split: (s) => [s] },
): string[] {
  if (max < 1) throw new RangeError("max must be greater than zero");
  if (html.length <= max) return [html];

  const plainFallback = () => fallback(html, max, deps.plain, deps.split);
  const chunks: string[] = [];
  const tokens = html.match(TOKEN) ?? [];
  let stack: string[] = [];
  let current = "";

  for (const token of tokens) {
    const name = tagName(token);
    const isOpening = Boolean(name) && !token.startsWith("</");
    let nextStack = stack;
    if (isOpening && FORMATTER_TAG.test(token)) {
      nextStack = [...stack, token];
    } else if (name && token.startsWith("</")) {
      if (!stack.length || tagName(stack[stack.length - 1]) !== name) {
        return plainFallback();
      }
      nextStack = stack.slice(0, -1);
    } else if (name) {
      return plainFallback();
    }

    const fits =
      current.length + token.length + closeTags(nextStack).length <= max;
    if (!fits && current.length === 0) return plainFallback();
    if (!fits) {
      chunks.push(current + closeTags(stack));
      current = stack.join("");
      if (current.length + token.length + closeTags(nextStack).length > max) {
        return plainFallback();
      }
    }
    current += token;
    stack = nextStack;
  }

  if (stack.length > 0) return plainFallback();
  if (current.length > 0) chunks.push(current);
  return chunks;
}

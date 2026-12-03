/**
 * Plain-text rendering of model output that mixes Markdown with HTML.
 *
 * Both HTML-aware gateways (Feishu, Telegram) end up sending *text* — Feishu
 * through its markdown renderer, Telegram through the plain-text fallback used
 * when a parse fails — so the shared job is: drop every tag, then decode the
 * entities the formatters emit.
 */

/** The entities the gateway formatters produce, plus spellings models emit. */
const HTML_ENTITY: Record<string, string> = {
  "&amp;": "&",
  "&lt;": "<",
  "&gt;": ">",
  "&quot;": '"',
  "&#39;": "'",
  "&#x27;": "'",
  "&nbsp;": " ",
};

const HTML_ENTITY_RE = /&(?:amp|lt|gt|quot|nbsp|#39|#x27);/g;

/**
 * Decode the entities above in a single pass.
 *
 * Chained per-entity replaces decode twice: `&amp;lt;` becomes `&lt;` and then
 * `<` on the next pass (CodeQL js/double-escaping). One regex plus a lookup
 * table decodes each entity exactly once, so a decoded `&` is never re-read as
 * the start of another entity.
 */
export function decodeHtmlEntities(text: string): string {
  return text.replace(
    HTML_ENTITY_RE,
    (entity) => HTML_ENTITY[entity] ?? entity,
  );
}

/**
 * Remove every HTML tag from `text`, keeping the content between tags.
 *
 * A character scan, not a regex. A tag-shaped regex cannot be a complete
 * sanitizer: `/<[^>]*>/g` leaves the tag prefix behind when the closing `>` is
 * missing, `/<script[^>]*>/g` misses `</script foo>`, and removing
 * `\son\w+\s*=` once can be reassembled by nested attribute text — the exact
 * shapes that reach a gateway from model output and from message splitting
 * that cut a message mid-tag (CodeQL js/incomplete-multi-character-sanitization,
 * js/bad-tag-filter).
 */
export function stripHtmlTags(text: string): string {
  let out = "";
  let i = 0;
  while (i < text.length) {
    const lt = text.indexOf("<", i);
    if (lt === -1) {
      out += text.slice(i);
      break;
    }
    out += text.slice(i, lt);
    const gt = text.indexOf(">", lt + 1);
    // A dangling `<` with no closing `>` cannot open a tag: drop only the `<`
    // so no partial tag can survive the scan.
    i = gt === -1 ? lt + 1 : gt + 1;
  }
  return out;
}

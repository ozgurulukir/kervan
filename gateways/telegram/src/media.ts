/**
 * Media helpers for the Telegram gateway: Markdown → Telegram HTML
 * conversion and base64 image extraction from model/tool output.
 */
import {
  decodeHtmlEntities,
  escapeHtml,
  replaceSmartuiFences,
  stripHtmlTags,
} from "kervan-ipc/gateway";

// ═══════════════════════════════════════════════════════════════
// Markdown → Telegram HTML converter
// ═══════════════════════════════════════════════════════════════

/** Reverse the entities applied in step 1, for scheme validation only. */
function unescapeHtmlEntities(text: string): string {
  return text
    .replace(/&quot;/g, '"')
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&");
}

/** Only web/mail schemes may become live anchors in the operator's chat. */
export function isSafeTelegramLinkTarget(target: string): boolean {
  if (!target || /[\u0000-\u001f\u007f]/.test(target)) return false;
  try {
    const url = new URL(target);
    return ["http:", "https:", "mailto:"].includes(url.protocol);
  } catch {
    return false;
  }
}

/**
 * Convert markdown-like text to Telegram-safe HTML.
 * Escapes raw HTML first, then applies safe formatting tags.
 */
export function markdownToTelegramHtml(text: string): string {
  // 1. Escape HTML entities first (shared helper also escapes the double
  //    quote, so a captured link target cannot break out of an attribute).
  let html = escapeHtml(text);

  // 2. Code blocks: ```lang\n...\n``` → <pre><code class="language-lang">...</code></pre>
  html = html.replace(/```(\w*)\n([\s\S]*?)```/g, (_m, lang, code) => {
    const cls = lang ? ` class="language-${lang}"` : "";
    return `<pre><code${cls}>${code.trimEnd()}</code></pre>`;
  });

  // 3. Inline code: `code` → <code>code</code>
  html = html.replace(/`([^`\n]+)`/g, "<code>$1</code>");

  // 4. Bold: **text** → <b>text</b>
  html = html.replace(/\*\*(.+?)\*\*/g, "<b>$1</b>");

  // 5. Italic: *text* → <i>text</i> (but not inside bold)
  html = html.replace(/(?<!\*)\*(?!\*)(.+?)(?<!\*)\*(?!\*)/g, "<i>$1</i>");

  // 6. Strikethrough: ~~text~~ → <s>text</s>
  html = html.replace(/~~(.+?)~~/g, "<s>$1</s>");

  // 7. Links: [text](url) → <a href="url">text</a>, but only for a validated
  //    http/https/mailto target (#471). Other schemes render as plain text.
  html = html.replace(
    /\[([^\]]+)\]\(([^)]+)\)/g,
    (_m, label: string, target: string) => {
      const url = unescapeHtmlEntities(String(target));
      if (!isSafeTelegramLinkTarget(url)) {
        return `${label} (${target})`;
      }
      return `<a href="${target}">${label}</a>`;
    },
  );

  return html;
}

/**
 * Last-resort plain-text rendering for an HTML message Telegram refused to
 * parse (e.g. a split landed inside a tag). Every tag goes, then the entities
 * the formatter emitted are reversed, so the operator still sees the content.
 *
 * Stripping *all* tags — not just the ones the formatter emits — is the point:
 * a split can leave a tag fragment (`<code class="language-di`) or a tag the
 * formatter never produced, and both would survive a whitelist regex. Tags are
 * removed before entities are decoded so a decoded `<` cannot open a new one.
 */
export function telegramHtmlToPlain(html: string): string {
  return decodeHtmlEntities(stripHtmlTags(html));
}

// ═══════════════════════════════════════════════════════════════
// Base64 image extraction
// ═══════════════════════════════════════════════════════════════
export interface ExtractedImage {
  buffer: Buffer;
  caption?: string;
}

export function extractBase64Images(text: string): {
  text: string;
  images: ExtractedImage[];
} {
  const images: ExtractedImage[] = [];
  let cleaned = text;

  // 1. Markdown image syntax: ![alt](data:image/...;base64,...)
  const mdImgRegex =
    /!\[([^\]]*)\]\(data:image\/(png|jpeg|jpg|gif|webp);base64,([A-Za-z0-9+/=\s]+)\)/g;
  let match: RegExpExecArray | null;
  while ((match = mdImgRegex.exec(text)) !== null) {
    try {
      const base64Data = match[3].replace(/\s/g, "");
      const buffer = Buffer.from(base64Data, "base64");
      if (buffer.length > 100) {
        images.push({ buffer, caption: match[1] || undefined });
      }
    } catch {
      /* skip */
    }
  }
  cleaned = cleaned.replace(mdImgRegex, "");

  // 2. MCP content format: {"type":"image","data":"base64...","mimeType":"image/png"}
  // Also handles arrays: [{"type":"image",...}]
  try {
    const parsed = JSON.parse(cleaned);
    const contents = Array.isArray(parsed?.content)
      ? parsed.content
      : Array.isArray(parsed)
        ? parsed
        : [];
    for (const item of contents) {
      if (item?.type === "image" && item?.data) {
        try {
          const buffer = Buffer.from(item.data, "base64");
          if (buffer.length > 100) {
            images.push({ buffer, caption: "📸 Screenshot" });
          }
        } catch {
          /* skip */
        }
      }
    }
    if (images.length > 0 && contents.length > 0) {
      // Extract text content from MCP response
      const textParts = contents
        .filter((c: any) => c?.type === "text")
        .map((c: any) => c.text || "");
      cleaned = textParts.join("\n");
    }
  } catch {
    /* not JSON, continue */
  }

  // 3. Standalone data URIs not in markdown syntax
  const dataUriRegex =
    /data:image\/(png|jpeg|jpg|gif|webp);base64,([A-Za-z0-9+/=\s]+)/g;
  while ((match = dataUriRegex.exec(cleaned)) !== null) {
    try {
      const base64Data = match[2].replace(/\s/g, "");
      const buffer = Buffer.from(base64Data, "base64");
      if (buffer.length > 100) {
        images.push({ buffer });
      }
    } catch {
      /* skip */
    }
  }
  cleaned = cleaned.replace(dataUriRegex, "[image]");

  // 4. Clean up very long base64 blocks that might have been missed
  cleaned = cleaned.replace(/[A-Za-z0-9+/=]{500,}/g, "[image data]");

  // 5. Clean up empty markdown image remnants
  cleaned = cleaned
    .replace(/!\[\]\(\)/g, "")
    .replace(/!\[[^\]]*\]\(\s*\)/g, "");

  // #889: non-web surfaces cannot render rich UI — degrade smartui fences before splitting.
  return { text: replaceSmartuiFences(cleaned.trim()), images };
}

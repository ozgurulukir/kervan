/**
 * Markdown pipeline migrated from `app.js` (#1237): marked renderer +
 * highlight.js + DOMPurify. If the sanitizer is unavailable the renderer fails
 * closed to escaped plain text — marked output never reaches innerHTML raw.
 */
import DOMPurify from "dompurify";
import hljs from "highlight.js/lib/common";
import { Marked } from "marked";
import { escapeHtml } from "./format";

type Purifier = (html: string) => string;

export interface MarkdownDeps {
  sanitize?: Purifier | null;
  highlight?: (code: string, lang: string) => string;
  marked?: Marked;
}

function resolveDefaultPurifier(): Purifier | null {
  try {
    if (typeof DOMPurify.sanitize === "function") {
      return (html) =>
        DOMPurify.sanitize(html, { USE_PROFILES: { html: true } });
    }
    if (typeof window !== "undefined") {
      const instance = DOMPurify(
        window as unknown as Parameters<typeof DOMPurify>[0],
      );
      if (instance && typeof instance.sanitize === "function") {
        return (html) =>
          instance.sanitize(html, { USE_PROFILES: { html: true } });
      }
    }
  } catch {
    // Fall through to the fail-closed path below.
  }
  return null;
}

export function escapePlainText(text: unknown): string {
  return (
    '<div class="md-plain">' +
    escapeHtml(text).replace(/\n/g, "<br>") +
    "</div>"
  );
}

export function safeCodeLanguage(lang: unknown): string {
  return (
    String(lang ?? "")
      .trim()
      .split(/\s+/)[0]
      ?.replace(/[^a-zA-Z0-9_+#.-]/g, "") ?? ""
  );
}

function defaultHighlight(code: string, lang: string): string {
  try {
    if (lang && hljs.getLanguage(lang))
      return hljs.highlight(code, { language: lang }).value;
    return hljs.highlightAuto(code).value;
  } catch {
    return escapeHtml(code);
  }
}

export interface MarkdownRenderer {
  renderMarkdown(text: unknown, options?: { plain?: boolean }): string;
  renderCodeBlock(code: string, lang: string, plain?: boolean): string;
}

export function createMarkdownRenderer(
  deps: MarkdownDeps = {},
): MarkdownRenderer {
  const sanitize: Purifier | null =
    deps.sanitize !== undefined ? deps.sanitize : resolveDefaultPurifier();
  const highlight = deps.highlight ?? defaultHighlight;
  const marked = deps.marked ?? new Marked({ gfm: true, breaks: true });
  let plainRender = false;

  const renderCodeBlock = (
    code: string,
    lang: string,
    plain = false,
  ): string => {
    const safe = safeCodeLanguage(lang);
    const cls = "hljs" + (safe ? " language-" + safe : "");
    const body = plain ? escapeHtml(code) : highlight(code, safe);
    return '<pre><code class="' + cls + '">' + body + "</code></pre>\n";
  };

  marked.use({
    renderer: {
      code(token) {
        return renderCodeBlock(token.text, token.lang ?? "", plainRender);
      },
    },
  });

  const renderMarkdown = (
    text: unknown,
    options: { plain?: boolean } = {},
  ): string => {
    const source = String(text ?? "");
    if (!sanitize) return escapePlainText(source);
    plainRender = options.plain === true;
    let parsed: string;
    try {
      const result = marked.parse(source);
      parsed = typeof result === "string" ? result : "";
    } catch {
      plainRender = false;
      return escapePlainText(source);
    } finally {
      plainRender = false;
    }
    try {
      return sanitize(parsed);
    } catch {
      return escapePlainText(source);
    }
  };

  return { renderMarkdown, renderCodeBlock };
}

export const defaultMarkdownRenderer = createMarkdownRenderer();

export function renderMarkdown(
  text: unknown,
  options?: { plain?: boolean },
): string {
  return defaultMarkdownRenderer.renderMarkdown(text, options);
}

// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import {
  createMarkdownRenderer,
  escapePlainText,
  renderMarkdown,
  safeCodeLanguage,
} from "./markdown";

describe("markdown renderer", () => {
  it("sanitizes hostile html and javascript links", () => {
    const html = renderMarkdown(
      '# Hello\n\n<img src=x onerror="window.__pwned=1">\n\n<script>window.__pwned=2</script>\n\n[click](javascript:alert(1))',
    );
    expect(html).toContain("<h1>Hello</h1>");
    expect(html).not.toContain("<script");
    expect(html).not.toMatch(/onerror/i);
    expect(html).not.toContain("javascript:");
    expect(html).not.toContain("<img src=x");
  });

  it("highlights fenced code and keeps a sanitized language class", () => {
    const html = renderMarkdown("```js\nconst a = 1;\n```");
    expect(html).toContain('class="hljs language-js"');
    expect(html).toContain("hljs-keyword");
    expect(safeCodeLanguage('js" onmouseover="x')).toBe("js");
    expect(safeCodeLanguage("py<svg>3")).toBe("pysvg3");
    expect(safeCodeLanguage("   ")).toBe("");
  });

  it("renders streaming tails plain and fails closed without a sanitizer", () => {
    const renderer = createMarkdownRenderer({ sanitize: null });
    const html = renderer.renderMarkdown('<img src=x onerror="pwn()">');
    expect(html).toBe(escapePlainText('<img src=x onerror="pwn()">'));
    expect(html).not.toContain("<img");
    expect(renderer.renderCodeBlock("const a = 1;", "js", true)).toContain(
      "const a = 1;",
    );
    expect(renderer.renderCodeBlock("const a = 1;", "js", true)).not.toContain(
      "hljs-keyword",
    );
  });

  it("degrades to escaped plain text when the sanitizer throws", () => {
    const renderer = createMarkdownRenderer({
      sanitize: () => {
        throw new Error("broken");
      },
    });
    const html = renderer.renderMarkdown("<b>hi</b>");
    expect(html).toBe(escapePlainText("<b>hi</b>"));
  });
});

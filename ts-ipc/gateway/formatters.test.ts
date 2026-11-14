import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import {
  plainFormatter,
  markdownFormatter,
  whatsappFormatter,
  escapeHtml,
} from "./formatters/index.js";

describe("Gateway Formatters", () => {
  describe("escapeHtml", () => {
    it('escapes all HTML special characters: &, <, >, "', () => {
      assert.equal(escapeHtml("&"), "&amp;");
      assert.equal(escapeHtml("<"), "&lt;");
      assert.equal(escapeHtml(">"), "&gt;");
      assert.equal(escapeHtml(`"`), "&quot;");
    });

    it("preserves single quotes", () => {
      assert.equal(escapeHtml("'hello'"), "'hello'");
    });

    it("handles empty string and strings without special characters", () => {
      assert.equal(escapeHtml(""), "");
      assert.equal(escapeHtml("Plain text 123!"), "Plain text 123!");
    });

    it("escapes repeated special characters", () => {
      assert.equal(
        escapeHtml('<<<>>>&&""'),
        "&lt;&lt;&lt;&gt;&gt;&gt;&amp;&amp;&quot;&quot;",
      );
    });

    it("escapes complex HTML structure string", () => {
      assert.equal(
        escapeHtml('<div class="test">"Fish & Chips"</div>'),
        "&lt;div class=&quot;test&quot;&gt;&quot;Fish &amp; Chips&quot;&lt;/div&gt;",
      );
    });
  });

  it("plainFormatter preserves text without markup", () => {
    assert.equal(plainFormatter.bold("hello"), "hello");
    assert.equal(plainFormatter.italic("world"), "world");
    assert.equal(plainFormatter.code("foo()"), "foo()");
    assert.equal(
      plainFormatter.link("Kervan", "https://example.com"),
      "Kervan (https://example.com)",
    );
    assert.equal(plainFormatter.header("Title"), "=== Title ===");
    assert.equal(plainFormatter.bullet("Item"), "• Item");
  });

  it("markdownFormatter applies standard markdown", () => {
    assert.equal(markdownFormatter.bold("hello"), "**hello**");
    assert.equal(markdownFormatter.italic("world"), "*world*");
    assert.equal(markdownFormatter.code("foo()"), "`foo()`");
    assert.equal(
      markdownFormatter.codeBlock("let x = 1;", "js"),
      "```js\nlet x = 1;\n```",
    );
    assert.equal(
      markdownFormatter.link("Kervan", "https://example.com"),
      "[Kervan](https://example.com)",
    );
    assert.equal(markdownFormatter.header("Title", 2), "## Title");
  });

  it("whatsappFormatter uses whatsapp-specific markers", () => {
    assert.equal(whatsappFormatter.bold("hello"), "*hello*");
    assert.equal(whatsappFormatter.italic("world"), "_world_");
    assert.equal(whatsappFormatter.code("foo()"), "`foo()`");
    assert.equal(whatsappFormatter.codeBlock("code"), "```\ncode\n```");
    assert.equal(
      whatsappFormatter.link("Link", "https://example.com"),
      "Link (https://example.com)",
    );
  });

  it("truncate limits output when string exceeds maximum", () => {
    const shortText = "abc";
    assert.equal(plainFormatter.truncate(shortText, 10), "abc");

    const longText = "a".repeat(100);
    const truncated = plainFormatter.truncate(longText, 50);
    assert.ok(truncated.length <= 50);
    assert.match(truncated, /\[truncated\]/);
  });
});

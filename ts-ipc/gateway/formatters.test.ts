import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import {
  plainFormatter,
  markdownFormatter,
  telegramHtmlFormatter,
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

  describe("telegramHtmlFormatter", () => {
    it("escapes content in bold, italic, code, header, and escape methods", () => {
      assert.equal(
        telegramHtmlFormatter.bold('hello <world> & "friends"'),
        "<b>hello &lt;world&gt; &amp; &quot;friends&quot;</b>",
      );
      assert.equal(
        telegramHtmlFormatter.italic('italic <tag> & "quote"'),
        "<i>italic &lt;tag&gt; &amp; &quot;quote&quot;</i>",
      );
      assert.equal(
        telegramHtmlFormatter.code('foo(<bar>) & "baz"'),
        "<code>foo(&lt;bar&gt;) &amp; &quot;baz&quot;</code>",
      );
      assert.equal(
        telegramHtmlFormatter.header('Header <1> & "2"'),
        "<b>Header &lt;1&gt; &amp; &quot;2&quot;</b>",
      );
      assert.equal(
        telegramHtmlFormatter.escape('<script>alert("x")</script>'),
        "&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;",
      );
    });

    it("handles codeBlock with and without language parameter", () => {
      assert.equal(
        telegramHtmlFormatter.codeBlock("x < 1 && y > 2;"),
        "<pre><code>x &lt; 1 &amp;&amp; y &gt; 2;</code></pre>",
      );
      assert.equal(
        telegramHtmlFormatter.codeBlock("let x = 1;", "ts"),
        '<pre><code class="language-ts">let x = 1;</code></pre>',
      );
      assert.equal(
        telegramHtmlFormatter.codeBlock("code", "c++&<script>"),
        '<pre><code class="language-c++&amp;&lt;script&gt;">code</code></pre>',
      );
    });

    it("escapes both link text and URL", () => {
      assert.equal(
        telegramHtmlFormatter.link(
          "Site & <More>",
          "https://example.com?a=1&b=2<3>",
        ),
        '<a href="https://example.com?a=1&amp;b=2&lt;3&gt;">Site &amp; &lt;More&gt;</a>',
      );
    });

    it("formats bullet items", () => {
      assert.equal(telegramHtmlFormatter.bullet("Item 1"), "• Item 1");
    });

    it("truncates long text correctly", () => {
      assert.equal(telegramHtmlFormatter.truncate("abc", 10), "abc");

      const longText = "a".repeat(100);
      const truncated = telegramHtmlFormatter.truncate(longText, 50);
      assert.ok(truncated.length <= 50);
      assert.match(truncated, /\n\n… \[truncated\]$/);

      // Edge case: maxLength <= suffix.length (suffix length is 17)
      assert.equal(telegramHtmlFormatter.truncate("hello world", 5), "hello");
    });
  });

  it("plainFormatter preserves text without markup", () => {
    assert.equal(plainFormatter.bold("hello"), "hello");
    assert.equal(plainFormatter.italic("world"), "world");
    assert.equal(plainFormatter.code("foo()"), "foo()");
    assert.equal(
      plainFormatter.link("BaoClaw", "https://example.com"),
      "BaoClaw (https://example.com)",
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
      markdownFormatter.link("BaoClaw", "https://example.com"),
      "[BaoClaw](https://example.com)",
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

import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import {
  plainFormatter,
  markdownFormatter,
  whatsappFormatter,
  telegramHtmlFormatter,
  escapeHtml,
  sanitizeTelegramHtml,
  decodeHtmlEntities,
  stripHtmlTags,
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

  describe("telegramHtmlFormatter", () => {
    it("wraps fragments in Telegram HTML tags", () => {
      assert.equal(telegramHtmlFormatter.bold("hello"), "<b>hello</b>");
      assert.equal(telegramHtmlFormatter.italic("world"), "<i>world</i>");
      assert.equal(telegramHtmlFormatter.code("foo()"), "<code>foo()</code>");
      assert.equal(telegramHtmlFormatter.header("Title"), "<b>Title</b>");
      assert.equal(telegramHtmlFormatter.bullet("Item"), "• Item");
    });

    it("escapes dynamic content before adding tags", () => {
      assert.equal(
        telegramHtmlFormatter.bold("<script>"),
        "<b>&lt;script&gt;</b>",
      );
      assert.equal(
        telegramHtmlFormatter.code("a & b"),
        "<code>a &amp; b</code>",
      );
      assert.equal(
        telegramHtmlFormatter.bullet("<img src=x>"),
        "• &lt;img src=x&gt;",
      );
      assert.equal(telegramHtmlFormatter.escape(`"`), "&quot;");
    });

    it("renders code blocks with a language class and escaped body", () => {
      assert.equal(
        telegramHtmlFormatter.codeBlock("if (a < b) {}", "rust"),
        '<pre><code class="language-rust">if (a &lt; b) {}</code></pre>',
      );
      assert.equal(
        telegramHtmlFormatter.codeBlock("<b>"),
        "<pre><code>&lt;b&gt;</code></pre>",
      );
    });

    it("renders links with an escaped href", () => {
      assert.equal(
        telegramHtmlFormatter.link("Kervan", 'https://x.test/?a="b"'),
        '<a href="https://x.test/?a=&quot;b&quot;">Kervan</a>',
      );
    });

    it("truncates long output without escaping the generated suffix", () => {
      const out = telegramHtmlFormatter.truncate("a".repeat(100), 40);
      assert.ok(out.length <= 40);
      assert.match(out, /\[truncated\]/);
      assert.ok(out.includes("…"));
    });
  });

  describe("sanitizeTelegramHtml", () => {
    it("leaves formatter output untouched", () => {
      const reply =
        '<b>Registered Tools</b>\n<code>a &amp; b</code>\n<pre><code class="language-diff">x &lt; y</code></pre>';
      assert.equal(sanitizeTelegramHtml(reply), reply);
    });

    it("escapes anchors smuggled in from daemon text (no live links)", () => {
      const evil = 'see <a href="https://evil.test">https://bank.test</a> now';
      const out = sanitizeTelegramHtml(evil);
      assert.doesNotMatch(out, /<a\b/);
      assert.match(out, /&lt;a href=&quot;https:\/\/evil\.test&quot;&gt;/);
      assert.match(out, /https:\/\/bank\.test/);
    });

    it("escapes tags the formatter never emits", () => {
      const out = sanitizeTelegramHtml(
        '<s>struck</s><span class="tg-spoiler">x</span>',
      );
      assert.doesNotMatch(out, /<(?:s|span)\b/);
      assert.match(out, /&lt;s&gt;struck&lt;\/s&gt;/);
    });

    it("escapes stray < > and bare & while keeping entities intact", () => {
      assert.equal(sanitizeTelegramHtml("a < b"), "a &lt; b");
      assert.equal(sanitizeTelegramHtml("x > y"), "x &gt; y");
      assert.equal(sanitizeTelegramHtml("AT&T"), "AT&amp;T");
      assert.equal(
        sanitizeTelegramHtml("&amp; &lt; &gt; &quot;"),
        "&amp; &lt; &gt; &quot;",
      );
    });

    it("rejects attribute smuggling on otherwise allowed tags", () => {
      const out = sanitizeTelegramHtml(
        '<code class="a" onclick="x()">y</code>',
      );
      assert.doesNotMatch(out, /<code\b/);
      assert.match(out, /&lt;code class=&quot;a&quot;/);
      assert.match(out, /onclick/); // kept only as inert literal text
    });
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
describe("stripHtmlTags / decodeHtmlEntities", () => {
  it("removes tag pairs and keeps the text between them", () => {
    assert.equal(stripHtmlTags("<b>bold</b> and <code>x</code>"), "bold and x");
    assert.equal(stripHtmlTags("no tags here"), "no tags here");
  });

  it("removes a tag whose end is not a bare '>'", () => {
    // The shapes a formatter-only regex misses: an attribute before the end
    // tag, a whitespace-padded end tag, and a tag split by chunking.
    assert.equal(stripHtmlTags("a<script foo=1>x</script >b"), "axb");
    assert.equal(stripHtmlTags("a</scr" + "ipt>b"), "ab");
  });

  it("cannot be reassembled: one pass, no rewrite of what it kept", () => {
    assert.equal(stripHtmlTags("<ifr<iframe>ame>"), "ame>");
    assert.equal(stripHtmlTags("<<b>>"), ">");
  });

  it("drops a dangling '<' but keeps the text after it", () => {
    assert.equal(stripHtmlTags("a < b"), "a  b");
  });

  it("decodes each entity exactly once", () => {
    assert.equal(decodeHtmlEntities("a &lt; b &amp; c"), "a < b & c");
    // A decoded '&' must not start a second entity.
    assert.equal(decodeHtmlEntities("&amp;lt;"), "&lt;");
    assert.equal(decodeHtmlEntities("&amp;amp;"), "&amp;");
    // Written as a list so the apostrophes cannot be miscounted.
    assert.equal(
      decodeHtmlEntities("&nbsp;&#39;&#x27;&quot;"),
      [" ", String.fromCharCode(39), String.fromCharCode(39), `"`].join(""),
    );
  });

  it("leaves an unknown entity alone", () => {
    assert.equal(decodeHtmlEntities("&copy; &amp;"), "&copy; &");
  });
});

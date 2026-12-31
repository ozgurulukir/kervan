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
  smartuiToText,
  replaceSmartuiFences,
  createSmartuiStreamFilter,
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

    it("closes open tags at the cut instead of leaving them dangling (#1530)", () => {
      // renderTools-style composed HTML: 300 short <code> items truncated at
      // the Telegram default used to slice mid-tag </code>, leaving one
      // extra open vs close, which Telegram rejects with HTTP 400.
      const composed = Array.from(
        { length: 300 },
        (_, i) => `• ${telegramHtmlFormatter.code(`t${i}`)}  abc\n`,
      ).join("");
      const out = telegramHtmlFormatter.truncate(composed, 3800);
      assert.ok(out.length <= 3800, `within budget: ${out.length}`);
      assert.equal(
        (out.match(/<code>/g) ?? []).length,
        (out.match(/<\/code>/g) ?? []).length,
        "balanced <code> open/close counts",
      );
      assert.match(out, /\[truncated\]$/);
      // Balanced output survives the sanitizer unchanged (no escaped tags).
      assert.equal(sanitizeTelegramHtml(out), out);

      const midTag = telegramHtmlFormatter.truncate(
        `<code>hello</code> ${"x".repeat(100)}`,
        30,
      );
      assert.ok(midTag.length <= 30);
      assert.match(midTag, /<\/code>\n\n… \[truncated\]$/);
      assert.equal(sanitizeTelegramHtml(midTag), midTag);
    });

    it("never splits a tag or entity and stays within budget (#1530)", () => {
      const cases: [string, string, number][] = [
        ["entity", "<b>a &amp; b &lt; c</b> " + "y".repeat(100), 25],
        [
          "nested pre/code with class",
          '<pre><code class="language-rust">' +
            "x".repeat(200) +
            "</code></pre>",
          60,
        ],
        [
          "link with escaped href",
          '<a href="https://example.com/?a=1&amp;b=2">label</a> ' +
            "z".repeat(100),
          40,
        ],
        ["tiny budget under the suffix", "<b>hello</b> world ".repeat(10), 8],
        // Raw-text callers (catalog.ts:71 truncates a daemon snippet): a
        // non-formatter tag or mismatched closer is literal text, not a
        // cut point — content after it must survive within budget, and
        // the sanitizer (which escapes it downstream) must keep the
        // result well-formed.
        [
          "non-formatter tag keeps following text",
          "<div>hi</div> " + "y".repeat(200),
          60,
        ],
        [
          "mismatched closer keeps following text",
          "hi </b> " + "y".repeat(200),
          60,
        ],
        [
          "script tag keeps following text",
          "<script>alert(1)</script> " + "decision ".repeat(30),
          160,
        ],
        // Nested closers reserved before a closer token is taken: the
        // prefix + generated closers fit instead of collapsing to suffix.
        [
          "nested closers fit the budget",
          "<pre><code>" + "x".repeat(100) + "</code></pre> " + "z".repeat(100),
          60,
        ],
      ];
      for (const [label, input, max] of cases) {
        const out = telegramHtmlFormatter.truncate(input, max);
        assert.ok(out.length <= max, `${label}: ${out.length} <= ${max}`);
        // No partial tag (`<cod…`) and no partial entity (`&am` at the cut).
        assert.doesNotMatch(out, /<[^<>]*$/, `${label}: no partial tag`);
        assert.doesNotMatch(out, /&[\w#]*$/, `${label}: no partial entity`);
        // Formatter markup is sanitizer-stable; literal raw-text tags are
        // escaped downstream (never left live/unbalanced), and the text
        // after them survives.
        const sanitized = sanitizeTelegramHtml(out);
        assert.doesNotMatch(
          sanitized,
          /<div|<script/,
          `${label}: no live raw-text tag after sanitize`,
        );
        if (label.includes("keeps following text")) {
          assert.match(out, /y{10,}|decision/, `${label}: following text kept`);
          assert.match(
            sanitized,
            /&lt;div&gt;|&lt;script&gt;|&lt;\/b&gt;/,
            `${label}: escaped`,
          );
        } else {
          assert.equal(sanitized, out, `${label}: sanitizer-stable`);
        }
      }
    });

    it("keeps lone `<`/`&` as literal text instead of dropping them (#1530)", () => {
      for (const input of ["a < b ".repeat(30), "a & b ".repeat(30)]) {
        const out = telegramHtmlFormatter.truncate(input, 60);
        assert.ok(out.length <= 60, `within budget: ${out.length}`);
        assert.match(out, /\[truncated\]$/);
        assert.ok(out.includes("<") || out.includes("&"), "lone char kept");
        // Downstream the sanitizer escapes the literal char — truncate
        // only has to not drop it or split a token.
        const sanitized = sanitizeTelegramHtml(out);
        assert.ok(
          sanitized.includes("&lt;") || sanitized.includes("&amp;"),
          "sanitizer escapes the lone char",
        );
      }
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

    it("escapes an unbalanced whitelist opening tag from daemon text", () => {
      assert.equal(
        sanitizeTelegramHtml("user said <b>hello"),
        "user said &lt;b&gt;hello",
      );
      assert.equal(sanitizeTelegramHtml("plain <pre>x"), "plain &lt;pre&gt;x");
      assert.equal(
        sanitizeTelegramHtml('user said <code class="language-py">x = 1'),
        "user said &lt;code class=&quot;language-py&quot;&gt;x = 1",
      );
    });

    it("escapes a stray whitelist closing tag", () => {
      assert.equal(
        sanitizeTelegramHtml("hello</b> world"),
        "hello&lt;/b&gt; world",
      );
    });

    it("escapes improperly nested whitelist tags", () => {
      assert.equal(
        sanitizeTelegramHtml("<b><i>hello</b></i>"),
        "&lt;b&gt;<i>hello&lt;/b&gt;</i>",
      );
    });

    it("keeps a balanced formatter-emitted pair even with daemon text around it", () => {
      const reply = "say <b>hello</b> then <i>bye</i>";
      assert.equal(sanitizeTelegramHtml(reply), reply);
    });

    it("keeps an empty balanced pair, escapes a non-whitelist uppercase tag", () => {
      assert.equal(sanitizeTelegramHtml("a<b></b>b"), "a<b></b>b");
      assert.equal(sanitizeTelegramHtml("<B>x</B>"), "&lt;B&gt;x&lt;/B&gt;");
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

describe("SmartUI text degradation (#889)", () => {
  const FALLBACK = "[SmartUI panel — renders only in the Kervan web gateway]";

  describe("per-component conversion", () => {
    it("heading renders Markdown levels and falls back to plain text", () => {
      assert.equal(
        smartuiToText({ type: "heading", text: "Hi", level: 2 }),
        "## Hi",
      );
      assert.equal(
        smartuiToText({ type: "heading", text: "Hi", level: 9 }),
        "Hi",
      );
    });

    it("text renders verbatim", () => {
      assert.equal(smartuiToText({ type: "text", text: "hello" }), "hello");
    });

    it("card renders its title and children recursively", () => {
      assert.equal(
        smartuiToText({
          type: "card",
          title: "Card",
          children: [{ type: "text", text: "inner" }],
        }),
        "**Card**\n\ninner",
      );
    });

    it("metrics emits one key:value line per item", () => {
      assert.equal(
        smartuiToText({
          type: "metrics",
          items: [
            { label: "CPU", value: "42%" },
            { label: "Mem", value: "8GB", delta: "+1" },
          ],
        }),
        "CPU: 42%\nMem: 8GB (+1)",
      );
    });

    it("table renders a GFM table with blank missing cells", () => {
      assert.equal(
        smartuiToText({
          type: "table",
          columns: [{ label: "A" }, { label: "B" }],
          rows: [["1", "2"], ["3"]],
        }),
        "| A | B |\n| --- | --- |\n| 1 | 2 |\n| 3 |  |",
      );
    });

    it("status emits bullets with state and detail", () => {
      assert.equal(
        smartuiToText({
          type: "status",
          items: [
            { label: "API", state: "ok" },
            { label: "DB", state: "warn", detail: "slow" },
          ],
        }),
        "- API: ok\n- DB: warn (slow)",
      );
    });

    it("alert prefixes warn/error tones and notes the web-only panel", () => {
      assert.equal(
        smartuiToText({
          type: "alert",
          tone: "warn",
          title: "Cat",
          text: "meow",
        }),
        "[!] Cat: meow (panel available in the web UI)",
      );
      assert.equal(
        smartuiToText({ type: "alert", tone: "info", text: "note" }),
        "note (panel available in the web UI)",
      );
    });

    it("progress defaults max to 100", () => {
      assert.equal(
        smartuiToText({ type: "progress", label: "Build", value: 40 }),
        "Build: 40/100 (panel available in the web UI)",
      );
    });

    it("list honors ordered and object items", () => {
      assert.equal(
        smartuiToText({
          type: "list",
          items: ["a", { text: "b", href: "u", detail: "d" }],
        }),
        "- a\n- b (u) — d",
      );
      assert.equal(
        smartuiToText({ type: "list", ordered: true, items: ["x", "y"] }),
        "1. x\n2. y",
      );
    });

    it("links emits unordered label/href bullets", () => {
      assert.equal(
        smartuiToText({
          type: "links",
          items: [{ label: "Docs", href: "https://d" }],
        }),
        "- Docs (https://d)",
      );
    });

    it("actions emits label and copy-pasteable prompt", () => {
      assert.equal(
        smartuiToText({
          type: "actions",
          items: [{ label: "Go", prompt: "do it" }],
        }),
        "- Go: do it",
      );
    });

    it("kv emits key:value lines", () => {
      assert.equal(
        smartuiToText({
          type: "kv",
          items: [
            { k: "A", v: "1" },
            { k: "B", v: "2" },
          ],
        }),
        "A: 1\nB: 2",
      );
    });

    it("timeline emits when — title: detail with empty parts omitted", () => {
      assert.equal(
        smartuiToText({
          type: "timeline",
          items: [
            { title: "Start", when: "9:00", detail: "ok" },
            { title: "End" },
          ],
        }),
        "- 9:00 — Start: ok\n- End",
      );
    });

    it("chart emits label:value pairs with an optional title", () => {
      assert.equal(
        smartuiToText({
          type: "chart",
          title: "Sales",
          labels: ["a", "b"],
          values: [1, 2],
        }),
        "Sales — a: 1, b: 2",
      );
      assert.equal(
        smartuiToText({ type: "chart", labels: ["a"], values: [7] }),
        "a: 7",
      );
    });

    it("form reports its field count as web-only", () => {
      assert.equal(
        smartuiToText({
          type: "form",
          title: "Signup",
          fields: [{}, {}, {}],
        }),
        'Form "Signup" (3 fields) — available in the web UI',
      );
    });

    it("activity-feed reports its title as a web-only panel", () => {
      assert.equal(
        smartuiToText({ type: "activity-feed", title: "Events" }),
        "Events — panel available in the web UI",
      );
      assert.equal(
        smartuiToText({ type: "activity-feed" }),
        "Activity feed — panel available in the web UI",
      );
    });

    it("telemetry reports its title as a web-only panel", () => {
      assert.equal(
        smartuiToText({ type: "telemetry", title: "Runs" }),
        "Runs — panel available in the web UI",
      );
      assert.equal(
        smartuiToText({ type: "telemetry" }),
        "Telemetry — panel available in the web UI",
      );
    });
  });

  describe("root shapes", () => {
    it("renders a nested {children} root", () => {
      assert.equal(
        smartuiToText({
          children: [
            { type: "text", text: "A" },
            { type: "text", text: "B" },
          ],
        }),
        "A\n\nB",
      );
    });

    it("renders a bare array root", () => {
      assert.equal(
        smartuiToText([
          { type: "text", text: "A" },
          { type: "text", text: "B" },
        ]),
        "A\n\nB",
      );
    });

    it("renders a typed root", () => {
      assert.equal(smartuiToText({ type: "heading", text: "T" }), "T");
    });

    it("resolves a flat {root, elements} graph with props merged", () => {
      assert.equal(
        smartuiToText({
          root: "a",
          elements: {
            a: { type: "card", props: { title: "Outer" }, children: ["b"] },
            b: { type: "text", props: { text: "Inner" } },
          },
        }),
        "**Outer**\n\nInner",
      );
    });

    it("cycle-guards flat id resolution", () => {
      assert.equal(
        smartuiToText({
          root: "a",
          elements: {
            a: { type: "card", props: { title: "Outer" }, children: ["a"] },
          },
        }),
        "**Outer**",
      );
    });
  });

  describe("unknown type and invalid input", () => {
    it("emits an unsupported note, never raw JSON", () => {
      const out = smartuiToText({ type: "kicker", text: "x" });
      assert.equal(out, "[unsupported SmartUI component: kicker]");
      assert.doesNotMatch(out, /\{\s*"/);
    });

    it("lowercases node.type before dispatch", () => {
      assert.equal(
        smartuiToText({ type: "HEADING", text: "X", level: 2 }),
        "## X",
      );
    });

    it("falls back on non-object roots", () => {
      assert.equal(smartuiToText(42), FALLBACK);
      assert.equal(smartuiToText(null), FALLBACK);
      assert.equal(smartuiToText("str"), FALLBACK);
    });

    it("turns an invalid-JSON fence into the fallback note", () => {
      const out = replaceSmartuiFences("```smartui\n{ not json }\n```");
      assert.equal(out, FALLBACK);
      assert.doesNotMatch(out, /\{/);
      assert.doesNotMatch(out, /not json/);
    });

    it("turns a non-object JSON fence into the fallback note", () => {
      assert.equal(replaceSmartuiFences("```smartui\n42\n```"), FALLBACK);
    });
  });

  describe("fence scanning", () => {
    it("converts multiple fences and preserves surrounding prose", () => {
      const src =
        "intro\n" +
        '```smartui\n{"type":"text","text":"one"}\n```\n' +
        "middle\n" +
        '```smartui\n{"type":"heading","text":"two","level":2}\n```\n' +
        "outro";
      const out = replaceSmartuiFences(src);
      assert.match(out, /intro/);
      assert.match(out, /one/);
      assert.match(out, /## two/);
      assert.match(out, /middle/);
      assert.match(out, /outro/);
      assert.doesNotMatch(out, /```smartui/);
    });

    it("passes text without a smartui fence through unchanged", () => {
      const plain = "just === text";
      assert.equal(replaceSmartuiFences(plain), plain);
      const js = "```js\nconst x = 1;\n```";
      assert.equal(replaceSmartuiFences(js), js);
    });

    it("converts an unclosed trailing fence to the fallback note", () => {
      const out = replaceSmartuiFences(
        'before\n```smartui\n{"type":"text","text":"x"}',
      );
      assert.match(out, /before/);
      assert.ok(out.includes(FALLBACK));
      assert.doesNotMatch(out, /\{\s*"/);
    });

    it("does not leak raw JSON from an incomplete final opener line (#1527)", () => {
      const out = replaceSmartuiFences(
        'before\n```smartui {"type":"text","text":"SECRET"}',
      );
      assert.equal(out, `before\n${FALLBACK}`);
      assert.doesNotMatch(out, /SECRET/);
      assert.doesNotMatch(out, /\{/);
      const tabbed = replaceSmartuiFences(
        '```smartui\t\t{"type":"text","text":"SECRET"}',
      );
      assert.equal(tabbed, FALLBACK);
    });

    it("degrades an incomplete opener line via the stream filter flush (#1527)", () => {
      const out: string[] = [];
      const filter = createSmartuiStreamFilter((t) => out.push(t));
      filter.push('before\n```smartui {"type":"text","text":"SECRET"}');
      filter.flush();
      const joined = out.join("");
      assert.ok(joined.includes("before"), `prose kept: ${joined}`);
      assert.ok(joined.includes(FALLBACK), `fallback emitted: ${joined}`);
      assert.doesNotMatch(joined, /SECRET/);
      assert.doesNotMatch(joined, /\{\s*"/);
    });

    it("converts a fence with an info-string suffix (#889 review)", () => {
      // The web renderer takes the first whitespace-delimited token as the
      // language, so `smartui status` renders rich THERE; every other surface
      // must degrade the same spec instead of printing raw JSON.
      const src =
        '```smartui status\n{"type":"text","text":"running"}\n```\nafter';
      const out = replaceSmartuiFences(src);
      assert.ok(out.includes("running"));
      assert.doesNotMatch(out, /\{"type"/);
      assert.ok(out.includes("after"));
    });

    it("an inline triple-backtick never truncates the body (#889 review)", () => {
      // A fence closes at line start (CommonMark), so an inline ``` inside a
      // spec string cannot split the body into leaked fragments.
      const src =
        "```smartui\n" +
        '{"type":"actions","items":[{"label":"Run","prompt":"see ```code"}]}\n' +
        "```";
      const out = replaceSmartuiFences(src);
      assert.ok(out.includes("Run"), `label rendered: ${out}`);
      assert.ok(out.includes("see ```code"), `prompt kept: ${out}`);
      assert.doesNotMatch(out, /\{"type"/);
      // And no second SmartUI section: the whole spec degraded as one unit
      // rather than body + leaked tail each producing output.
      assert.equal(out.split(FALLBACK).length, 1);
    });

    it("a shared-subtree DAG degrades instead of exploding (#889 review)", () => {
      // 30 layers x 2-wide, every node referencing both next-layer nodes: the
      // old build-a-tree-per-path walk expanded 2^30 paths from a ~4 KB spec
      // and OOM-aborted the process (uncatchable V8 heap crash). Memoized
      // resolution is linear in work; the rendered TEXT of that much sharing
      // is still exponential, so the production fence path catches the
      // RangeError and degrades to the fallback note — bounded, never fatal.
      const elements: Record<string, unknown> = {};
      const layers = 30;
      for (let layer = 0; layer < layers; layer++) {
        for (let col = 0; col < 2; col++) {
          const id = `n${layer}-${col}`;
          const next =
            layer + 1 < layers ? [`n${layer + 1}-0`, `n${layer + 1}-1`] : [];
          elements[id] = {
            type: "card",
            props: { title: `L${layer}${col}` },
            children: next,
          };
        }
      }
      const out = replaceSmartuiFences(
        "```smartui\n" + JSON.stringify({ root: "n0-0", elements }) + "\n```",
      );
      assert.ok(out.includes(FALLBACK), `degraded: ${out.slice(0, 80)}`);
      assert.doesNotMatch(out, /\{"type"/);
    });

    it("smartuiToText throws RangeError on the same DAG instead of OOM (#889 review)", () => {
      // Regression: node memoization alone left the rendered TEXT unbounded —
      // a 60-element diamond rendered 2^30 leaf paths and aborted the
      // process with an uncatchable V8 heap crash before any budget fired.
      // The output-char budget makes the direct caller see the same
      // RangeError the fence path degrades on, never a dead process.
      const elements: Record<string, unknown> = {};
      const layers = 30;
      for (let layer = 0; layer < layers; layer++) {
        for (let col = 0; col < 2; col++) {
          const id = `n${layer}-${col}`;
          const next =
            layer + 1 < layers ? [`n${layer + 1}-0`, `n${layer + 1}-1`] : [];
          elements[id] = {
            type: "card",
            props: { title: `L${layer}${col}` },
            children: next,
          };
        }
      }
      assert.throws(
        () => smartuiToText({ root: "n0-0", elements }),
        RangeError,
        "direct callers get the documented RangeError, not a heap abort",
      );
    });

    it("a card joining many references to one large child is refused", () => {
      // 120k chars of references to a 20k child on two elements. The running
      // sum refuses this shape as well; what the reference check adds — the
      // join never being built — is not observable from the return value.
      const big = "x".repeat(20_000);
      const elements = {
        big: { type: "text", props: { text: big } },
        root: {
          type: "card",
          props: { title: "r" },
          children: Array.from({ length: 6 }, () => "big"),
        },
      };
      assert.throws(
        () => smartuiToText({ root: "root", elements }),
        RangeError,
        "120k chars of references cannot pass a 100k budget on 2 elements",
      );
      // The same child referenced twice is inside the budget, and a renderer
      // that ignores children is not degraded by them.
      elements.root.children = ["big", "big"];
      assert.equal(
        smartuiToText({ root: "root", elements }),
        `**r**\n\n${big}\n\n${big}`,
      );
      elements.root.children = Array.from({ length: 6 }, () => "big");
      elements.root.type = "text";
      elements.root.props = { text: "p" };
      assert.equal(smartuiToText({ root: "root", elements }), "p");
    });

    it("a moderate shared-subtree DAG renders its content", () => {
      // Sharing that stays small enough to print must keep printing: 4 layers
      // x 2-wide duplicates each leaf a bounded number of times.
      const elements: Record<string, unknown> = {};
      const layers = 4;
      for (let layer = 0; layer < layers; layer++) {
        for (let col = 0; col < 2; col++) {
          const id = `m${layer}-${col}`;
          const next =
            layer + 1 < layers ? [`m${layer + 1}-0`, `m${layer + 1}-1`] : [];
          elements[id] = {
            type: "card",
            props: { title: `M${layer}${col}` },
            children: next,
          };
        }
      }
      const out = smartuiToText({ root: "m0-0", elements });
      assert.ok(out.includes("**M00**"), `root rendered: ${out.slice(0, 80)}`);
      assert.ok(out.includes("M31"), "deepest layer reached");
    });

    it("a flat graph beyond the element budget degrades to the fallback note", () => {
      const elements: Record<string, unknown> = {};
      for (let i = 0; i < 2500; i++) {
        elements[`e${i}`] = {
          type: "card",
          props: { title: `c${i}` },
          children: i + 1 < 2500 ? [`e${i + 1}`] : [],
        };
      }
      const out = replaceSmartuiFences(
        "```smartui\n" + JSON.stringify({ root: "e0", elements }) + "\n```",
      );
      assert.ok(out.includes(FALLBACK));
      assert.doesNotMatch(out, /\{"type"/);
    });

    it("handles pathological openers linearly and preserves non-smartui tokens", () => {
      const manyTabs = "```smartui" + "\t".repeat(50_000);
      assert.equal(replaceSmartuiFences(manyTabs), manyTabs);
      const manyOpeners = "```smartui\n".repeat(10_000);
      assert.equal(replaceSmartuiFences(manyOpeners), FALLBACK);
      const similarLang = '```smartui2\n{"type":"text","text":"raw"}\n```';
      assert.equal(replaceSmartuiFences(similarLang), similarLang);
      const crlf =
        'before\r\n```smartui\r\n{"type":"text","text":"ok"}\r\n```\r\nafter';
      assert.equal(replaceSmartuiFences(crlf), "before\r\nok\r\nafter");
    });

    it("the stream filter emits prose immediately and never tears a fence", () => {
      const out: string[] = [];
      const filter = createSmartuiStreamFilter((t) => out.push(t));
      // Prose flows chunk-by-chunk with no holdback.
      filter.push("hello ");
      assert.deepEqual(out, ["hello "], "prose is immediate");
      // A fence split across chunks is held until it closes, then converted
      // as one unit — raw JSON never prints mid-stream.
      const body = '{"type":"text","text":"in a fence"}';
      filter.push("```smart");
      filter.push("ui\n");
      assert.deepEqual(out, ["hello "], "a partial/pending fence is held");
      filter.push(`${body}\n`);
      assert.deepEqual(out, ["hello "], "still held: no closer yet");
      filter.push("```\nafter");
      assert.ok(out.join("").includes("in a fence"));
      assert.ok(out.join("").includes("after"));
      assert.ok(!out.join("").includes('{"type"'), "no raw JSON leaked");
      // An unterminated fence at flush becomes the fallback note.
      const tail: string[] = [];
      const filter2 = createSmartuiStreamFilter((t) => tail.push(t));
      filter2.push('text\n```smartui\n{"type":"text"');
      filter2.flush();
      assert.ok(tail.join("").includes(FALLBACK));
      assert.ok(!tail.join("").includes('{"type"'));
    });
  });
});

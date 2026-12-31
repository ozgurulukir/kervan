import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { renderMarkdownWithSmartui } from "./markdownSmartui.js";
import { renderMarkdown } from "./markdownRenderer.js";
import { sanitizeTerminalText } from "./sanitize.js";

describe("CLI smartui degradation (#889)", () => {
  it("degrades a smartui fence to readable text, not a JSON code block", () => {
    const input =
      '```smartui\n{"type":"metrics","items":[{"label":"Users","value":"42"}]}\n```';
    const out = renderMarkdownWithSmartui(input);
    assert.ok(out.includes("Users: 42"), "converted text present");
    assert.ok(!out.includes("smartui"), "no smartui code-block header");
    assert.ok(!out.includes('{"type"'), "no raw JSON leaked");
  });

  it("renders the fallback note for invalid smartui JSON", () => {
    const input = "```smartui\n{ not json }\n```";
    const out = renderMarkdownWithSmartui(input);
    assert.ok(
      out.includes("[SmartUI panel — renders only in the Kervan web gateway]"),
      "fallback note present",
    );
    assert.ok(!out.includes("{ not json }"), "raw body not leaked");
  });

  it("strips JSON-escaped terminal sequences the smartui conversion reintroduces (#1502)", () => {
    // The fence body carries literal \u001b / \u0007 JSON escapes, which
    // caller-side sanitization cannot see as escapes; JSON.parse in the
    // smartui conversion decodes them back into raw control bytes.
    const input =
      '```smartui\n{"type":"text","text":"\\u001b[2J\\u001b]52;c;cGF5bG9hZA==\\u0007after"}\n```';
    const hostile = ["\x1b[2J", "\x1b]52;c;cGF5bG9hZA==\x07", "\x07"];
    // Mirrors both CLI call sites, which sanitize before this call.
    const out = renderMarkdownWithSmartui(sanitizeTerminalText(input));
    for (const seq of hostile) {
      assert.ok(
        !out.includes(seq),
        `raw sequence survived conversion: ${JSON.stringify(seq)}`,
      );
    }
    assert.ok(!out.includes("\x1b]"), "no OSC sequence survives conversion");
    assert.ok(out.includes("after"), "benign smartui text still renders");
    // The renderer's own SGR codes are added after sanitization, so
    // legitimate markdown styling is unaffected.
    assert.match(renderMarkdownWithSmartui("**bold**"), /\x1b\[[0-9;]*m/);
    // Defense in depth: the helper is safe even without a sanitizing caller.
    const direct = renderMarkdownWithSmartui(input);
    assert.ok(!direct.includes("\x1b[2J"), "screen clear survives direct call");
    assert.ok(!direct.includes("\x1b]"), "OSC survives direct call");
  });

  it("inline code before a link does not corrupt ANSI output (#1536)", () => {
    const out = renderMarkdown(
      "Run `kervan init` then see [docs](https://example.com)",
    );
    // Every ESC byte starts a well-formed SGR sequence: ESC [ params m.
    assert.doesNotMatch(out, /\x1b(?!\[[0-9;]*m)/);
    // The code span and link text survive with their full styling.
    assert.ok(out.includes("kervan init"), "code span text present");
    assert.ok(
      out.includes("\x1b[4m\x1b[34mdocs\x1b[0m"),
      "link rendered with underline+blue SGR",
    );
    // Markup markers are consumed, not leaked into the output.
    assert.ok(!out.includes("[docs]"), "raw link markup consumed");
    assert.ok(!out.includes("`kervan init`"), "raw code ticks consumed");
  });

  it("bold before a link does not corrupt ANSI output (#1536)", () => {
    const out = renderMarkdown("**important** see [docs](https://example.com)");
    assert.doesNotMatch(out, /\x1b(?!\[[0-9;]*m)/);
    assert.ok(
      out.includes("\x1b[1mimportant\x1b[0m"),
      "bold rendered with SGR",
    );
    assert.ok(
      out.includes("\x1b[4m\x1b[34mdocs\x1b[0m"),
      "link rendered with underline+blue SGR",
    );
  });

  it("a link inside bold renders the link text bold and linked (#1536)", () => {
    const out = renderMarkdown("**see [docs](https://example.com) now**");
    assert.doesNotMatch(out, /\x1b(?!\[[0-9;]*m)/);
    assert.ok(!out.includes("](https://example.com)"), "url markup consumed");
    assert.ok(out.includes("docs"), "link text survives inside bold");
    assert.ok(out.includes("\x1b[1m"), "outer bold SGR present");
  });

  it("markup inside inline code stays literal (#1536)", () => {
    const out = renderMarkdown("Run `[x](y)` literally");
    assert.doesNotMatch(out, /\x1b(?!\[[0-9;]*m)/);
    assert.ok(out.includes("[x](y)"), "code content kept literal");
    assert.ok(out.includes("\x1b[2m"), "code span dim SGR present");
  });

  it("inline code inside a link label renders inside the link (#1536)", () => {
    const out = renderMarkdown("see [a `code`](https://example.com) end");
    assert.doesNotMatch(out, /\x1b(?!\[[0-9;]*m)/);
    // Outer link SGR wraps the recursively rendered code span.
    assert.ok(
      out.includes("\x1b[4m\x1b[34ma \x1b[2m"),
      "link SGR present, code SGR nested inside",
    );
    assert.ok(out.includes("code"), "code text survives inside link label");
    assert.ok(!out.includes("](https://example.com)"), "url markup consumed");
  });

  it("base renderMarkdown still renders a plain js fence as a code block", () => {
    const out = renderMarkdown("```js\nconst x=1;\n```");
    assert.ok(out.includes("╭"), "code-block top border present");
    assert.ok(out.includes("const"), "code content present");
  });

  it("does not throw RangeError for a lang fence at columns 1-3 (#1539)", () => {
    const descriptor = Object.getOwnPropertyDescriptor(
      process.stdout,
      "columns",
    );
    const restore = () => {
      if (descriptor)
        Object.defineProperty(process.stdout, "columns", descriptor);
      else delete (process.stdout as { columns?: number }).columns;
    };
    for (const columns of [1, 2, 3]) {
      Object.defineProperty(process.stdout, "columns", {
        value: columns,
        configurable: true,
        writable: true,
      });
      try {
        assert.ok(renderMarkdown("```js\nx\n```").includes("x"));
        assert.equal(typeof renderMarkdown("---"), "string");
      } finally {
        restore();
      }
    }
  });

  it("does not throw RangeError at narrow terminal widths (#1517)", () => {
    const descriptor = Object.getOwnPropertyDescriptor(
      process.stdout,
      "columns",
    );
    const restore = () => {
      if (descriptor)
        Object.defineProperty(process.stdout, "columns", descriptor);
      else delete (process.stdout as { columns?: number }).columns;
    };
    for (const columns of [1, 2, 0, -10, Number.NaN]) {
      Object.defineProperty(process.stdout, "columns", {
        value: columns,
        configurable: true,
        writable: true,
      });
      try {
        assert.ok(renderMarkdown("```\ncode\n```").includes("code"));
        assert.equal(typeof renderMarkdown("---"), "string");
      } finally {
        restore();
      }
    }
  });
});

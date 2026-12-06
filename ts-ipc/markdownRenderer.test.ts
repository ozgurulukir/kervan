import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { renderMarkdownWithSmartui } from "./markdownSmartui.js";
import { renderMarkdown } from "./markdownRenderer.js";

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

  it("base renderMarkdown still renders a plain js fence as a code block", () => {
    const out = renderMarkdown("```js\nconst x=1;\n```");
    assert.ok(out.includes("╭"), "code-block top border present");
    assert.ok(out.includes("const"), "code content present");
  });
});

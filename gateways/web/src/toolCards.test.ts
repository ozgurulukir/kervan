// Regression tests for the web-search result card renderer in
// public/toolCards.js — lifted with the real classic-script source the same
// way webIssueFixes.test.ts lifts app.js helpers, so the production code
// (not a re-implementation) is what runs.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const TOOL_CARDS = fs.readFileSync(
  new URL("../public/toolCards.js", import.meta.url),
  "utf8",
);

/** Lift a classic-script function so it can be called like the browser does. */
function lift(name: string): any {
  const at = TOOL_CARDS.indexOf("function " + name + "(");
  assert.ok(at > 0, `${name} must exist in toolCards.js`);
  const start = TOOL_CARDS.lastIndexOf("\n", at) + 1;
  let depth = 0;
  for (let i = TOOL_CARDS.indexOf("{", at); i < TOOL_CARDS.length; i++) {
    if (TOOL_CARDS[i] === "{") depth++;
    else if (TOOL_CARDS[i] === "}" && --depth === 0) {
      const src = TOOL_CARDS.slice(start, i + 1);
      return new Function(`${src}\nreturn ${name};`)();
    }
  }
  throw new assert.AssertionError({ message: `${name} is not brace-balanced` });
}

describe("web-search result card href guard", () => {
  const renderWebSearchResults = lift("renderWebSearchResults");
  // The production esc() HTML-escapes; for scheme behavior an identity
  // mapping is the strictest witness — anything dangerous in `x.url` would
  // land verbatim in the markup.
  const esc = (s: unknown) => String(s);
  const el = { className: "", innerHTML: "", ownerDocument: {} as Document };

  test("a javascript: URL collapses to a # href", () => {
    el.innerHTML = "";
    const rendered = renderWebSearchResults(
      el,
      {
        results: [{ url: "javascript:alert(1)", title: "evil", snippet: "s" }],
      },
      esc,
    );
    assert.equal(rendered, true);
    assert.ok(!el.innerHTML.includes("javascript:"), el.innerHTML);
    assert.ok(el.innerHTML.includes('href="#"'), el.innerHTML);
  });

  test("an http(s) URL is rendered as-is", () => {
    el.innerHTML = "";
    renderWebSearchResults(
      el,
      {
        results: [
          { url: "https://example.test/doc", title: "doc", snippet: "s" },
          { url: "http://example.test/other", title: "other", snippet: "s" },
        ],
      },
      esc,
    );
    assert.ok(el.innerHTML.includes('href="https://example.test/doc"'));
    assert.ok(el.innerHTML.includes('href="http://example.test/other"'));
  });

  test("protocol-relative and unknown schemes are refused too", () => {
    el.innerHTML = "";
    renderWebSearchResults(
      el,
      {
        results: [
          { url: "//example.test/path", title: "proto-relative", snippet: "" },
          { url: "data:text/html,hi", title: "data", snippet: "" },
        ],
      },
      esc,
    );
    assert.equal((el.innerHTML.match(/href="#"/g) ?? []).length, 2);
  });
});

import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { splitHtmlMessage } from "./htmlMessageSplitter.js";
import { telegramHtmlToPlain } from "./media.js";
import { splitMessage } from "./messageSplitter.js";

const deps = { plain: telegramHtmlToPlain, split: splitMessage };

describe("splitHtmlMessage (#1202)", () => {
  test("splits a long <b> span into balanced, capped chunks", () => {
    const html = `<b>${"a".repeat(50)}</b>`;
    const chunks = splitHtmlMessage(html, 20, deps);
    assert.ok(chunks.length > 1);
    for (const chunk of chunks) {
      assert.ok(chunk.length <= 20);
      assert.equal(
        (chunk.match(/<b>/g) ?? []).length,
        (chunk.match(/<\/b>/g) ?? []).length,
      );
      assert.doesNotMatch(chunk, /<b[^>]*$|<\/b[^>]*$/);
    }
    assert.equal(
      chunks.map((c) => telegramHtmlToPlain(c)).join(""),
      "a".repeat(50),
    );
    assert.match(chunks[0], /^<b>/);
    assert.match(chunks[chunks.length - 1], /<\/b>$/);
  });

  test("never cuts an entity or a tag attribute across the limit", () => {
    const html = `<code class="language-js">${"&amp;".repeat(40)}</code>`;
    const chunks = splitHtmlMessage(html, 60, deps);
    assert.ok(chunks.length > 1);
    for (const chunk of chunks) {
      assert.ok(chunk.length <= 60);
      assert.doesNotMatch(chunk, /&(amp|lt|gt|quot)?$/);
      assert.doesNotMatch(chunk, /<code class="[^"]*$/);
    }
    assert.equal(
      chunks.map((c) => telegramHtmlToPlain(c)).join(""),
      "&".repeat(40),
    );
  });

  test("keeps nested pre/code formatting across chunks", () => {
    const html = `<pre><code class="language-ts">${"z".repeat(100)}</code></pre>`;
    const chunks = splitHtmlMessage(html, 60, deps);
    assert.ok(chunks.length > 1);
    assert.match(chunks[0], /^<pre><code class="language-ts">/);
    assert.match(chunks[chunks.length - 1], /<\/code><\/pre>$/);
    assert.equal(
      chunks.map((c) => telegramHtmlToPlain(c)).join(""),
      "z".repeat(100),
    );
  });

  test("falls back to clean plain chunks for unbalanced markup", () => {
    const chunks = splitHtmlMessage(`<b>${"q".repeat(50)}`, 20, deps);
    assert.ok(chunks.every((c) => c.length <= 20));
    assert.ok(chunks.every((c) => !c.includes("<")));
    assert.equal(chunks.join(""), "q".repeat(50));
  });

  test("short messages and bad limits behave", () => {
    assert.deepStrictEqual(splitHtmlMessage("<b>hi</b>"), ["<b>hi</b>"]);
    assert.throws(() => splitHtmlMessage("x", 0), RangeError);
  });
});

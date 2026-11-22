/**
 * Telegram HTML link safety (#471): the bespoke Markdown converter must use
 * the shared escaping helper and allow only web/mail link targets.
 */
import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  isSafeTelegramLinkTarget,
  markdownToTelegramHtml,
  telegramHtmlToPlain,
} from "./media.js";

describe("markdownToTelegramHtml link safety (#471)", () => {
  test("escapes the double quote via the shared helper", () => {
    const out = markdownToTelegramHtml('a "quoted" <b> & text');
    assert.equal(out, "a &quot;quoted&quot; &lt;b&gt; &amp; text");
  });

  test("renders http/https/mailto targets as live anchors", () => {
    const out = markdownToTelegramHtml(
      "[site](https://example.com/a?x=1&y=2) [mail](mailto:a@b.com)",
    );
    assert.match(
      out,
      /<a href="https:\/\/example\.com\/a\?x=1&amp;y=2">site<\/a>/,
    );
    assert.match(out, /<a href="mailto:a@b\.com">mail<\/a>/);
  });

  test("does not render non-web schemes as anchors", () => {
    for (const target of [
      "javascript:alert(1)",
      "data:text/html,<script>alert(1)</script>",
      "file:///etc/passwd",
      "vbscript:msgbox(1)",
    ]) {
      const out = markdownToTelegramHtml(`[click](${target})`);
      assert.equal(out.includes("<a "), false, target);
      assert.match(out, /click \(/);
    }
  });

  test("a quoted target cannot break out of the href attribute", () => {
    const out = markdownToTelegramHtml(
      '[x](https://example.com" onclick="alert(1))',
    );
    assert.equal(out.includes("<a "), false, out);
    assert.equal(out.includes('<a href="https://example.com"'), false, out);
  });

  test("scheme validation rejects control characters and malformed URLs", () => {
    assert.equal(isSafeTelegramLinkTarget("https://ok.example"), true);
    assert.equal(isSafeTelegramLinkTarget("mailto:a@b.com"), true);
    assert.equal(isSafeTelegramLinkTarget("javascript:alert(1)"), false);
    assert.equal(isSafeTelegramLinkTarget("https://x\nSet-Cookie: a=b"), false);
    assert.equal(isSafeTelegramLinkTarget("not a url"), false);
    assert.equal(isSafeTelegramLinkTarget(""), false);
  });
});

describe("telegramHtmlToPlain fallback", () => {
  test("strips formatter tags and reverses entities", () => {
    const html =
      '<b>Registered Tools</b>\n<code>a &lt; b</code>\n<pre><code class="language-diff">-old\n+new</code></pre>';
    const plain = telegramHtmlToPlain(html);
    assert.match(plain, /Registered Tools/);
    assert.match(plain, /a < b/);
    assert.match(plain, /-old\n\+new/);
    assert.equal(/<\/?(?:b|i|code|pre|a)\b/.test(plain), false);
    assert.equal(plain.includes("class="), false);
  });
});

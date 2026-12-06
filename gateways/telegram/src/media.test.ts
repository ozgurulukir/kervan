/**
 * Telegram HTML link safety (#471): the bespoke Markdown converter must use
 * the shared escaping helper and allow only web/mail link targets.
 */
import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  extractBase64Images,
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

describe("extractBase64Images smartui degradation (#889)", () => {
  const metricsFence =
    '```smartui\n{"type":"metrics","items":[{"label":"CPU","value":"42%"}]}\n```';

  test("degrades a smartui fence to text instead of leaking raw JSON", () => {
    const { text } = extractBase64Images(metricsFence);
    assert.match(text, /CPU: 42%/);
    assert.equal(text.includes('{"type"'), false, text);
  });

  test("the Telegram HTML composition has no <pre> and no escaped JSON", () => {
    const { text } = extractBase64Images(metricsFence);
    const html = markdownToTelegramHtml(text);
    assert.match(html, /CPU: 42%/);
    assert.equal(html.includes("<pre>"), false, html);
    assert.equal(html.includes("&quot;type&quot;"), false, html);
  });

  test("still extracts a base64 image and keeps surrounding text", () => {
    const data = Buffer.from("x".repeat(200)).toString("base64");
    const { text, images } = extractBase64Images(
      `hello ![](data:image/png;base64,${data}) world`,
    );
    assert.equal(images.length, 1);
    assert.equal(images[0].buffer.length, 200);
    assert.match(text, /hello/);
    assert.match(text, /world/);
  });
});

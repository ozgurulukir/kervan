import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { copyToClipboard, MAX_CLIPBOARD_CHARS } from "./clipboard.js";

// Stubs process.stdout.write to capture escape-sequence output and always
// restores the original, so a failing assertion cannot leak the stub.
function withStubbedStdout<T>(run: () => T): { result: T; written: string } {
  const originalWrite = process.stdout.write;
  let written = "";
  process.stdout.write = ((chunk: any) => {
    written += chunk.toString();
    return true;
  }) as any;
  try {
    return { result: run(), written };
  } finally {
    process.stdout.write = originalWrite;
  }
}

describe("copyToClipboard", () => {
  test("returns false when given an empty string", () => {
    assert.equal(copyToClipboard(""), false);
  });

  test("encodes text to base64 and writes OSC 52 sequence to process.stdout.write", () => {
    // Pinned literal so a regression in the encoder cannot pass by
    // recomputing the same wrong value on both sides.
    const { result, written } = withStubbedStdout(() =>
      copyToClipboard("Hello, World!"),
    );
    assert.equal(result, true);
    assert.equal(written, "\x1b]52;c;SGVsbG8sIFdvcmxkIQ==\x07");
  });

  test("truncates text exceeding MAX_CLIPBOARD_CHARS", () => {
    const longInput = "a".repeat(MAX_CLIPBOARD_CHARS + 1000);
    const { result, written } = withStubbedStdout(() =>
      copyToClipboard(longInput),
    );
    const expectedBase64 = Buffer.from(
      longInput.slice(0, MAX_CLIPBOARD_CHARS),
      "utf-8",
    ).toString("base64");
    assert.equal(result, true);
    assert.equal(written, `\x1b]52;c;${expectedBase64}\x07`);
  });

  test("truncates 40k multibyte CJK characters to byte limit on char boundary (#531)", () => {
    // 40,000 Chinese characters = 120,000 UTF-8 bytes
    const cjk = "中文字符测试".repeat(6667);
    const { result, written } = withStubbedStdout(() => copyToClipboard(cjk));
    assert.equal(result, true);

    // Extract base64 payload from \x1b]52;c;<base64>\x07
    const match = written.match(/\x1b\]52;c;([A-Za-z0-9+/=]+)\x07/);
    assert.ok(match, "must produce valid OSC 52 sequence");
    const decodedBuf = Buffer.from(match[1], "base64");
    assert.ok(
      decodedBuf.length <= MAX_CLIPBOARD_CHARS,
      `decoded payload must be <= ${MAX_CLIPBOARD_CHARS} bytes (was ${decodedBuf.length})`,
    );

    // Verify valid UTF-8 round-trip with no replacement characters
    const text = decodedBuf.toString("utf-8");
    assert.ok(!text.includes("\uFFFD"), "must not split multibyte character");
    assert.ok(text.length > 0);
  });

  test("returns false when process.stdout.write throws an error", () => {
    const originalWrite = process.stdout.write;
    process.stdout.write = (() => {
      throw new Error("stdout write error");
    }) as any;
    try {
      assert.equal(copyToClipboard("test error"), false);
    } finally {
      process.stdout.write = originalWrite;
    }
  });
});

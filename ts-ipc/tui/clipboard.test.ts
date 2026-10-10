import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { copyToClipboard } from "./clipboard.js";

describe("copyToClipboard", () => {
  test("returns false when given an empty string", () => {
    assert.equal(copyToClipboard(""), false);
  });

  test("encodes text to base64 and writes OSC 52 sequence to process.stdout.write", () => {
    const originalWrite = process.stdout.write;
    let writtenData = "";
    process.stdout.write = ((chunk: any) => {
      writtenData += chunk.toString();
      return true;
    }) as any;

    try {
      const input = "Hello, World!";
      const result = copyToClipboard(input);
      const expectedBase64 = Buffer.from(input, "utf-8").toString("base64");
      const expectedOSC52 = `\x1b]52;c;${expectedBase64}\x07`;

      assert.equal(result, true);
      assert.equal(writtenData, expectedOSC52);
    } finally {
      process.stdout.write = originalWrite;
    }
  });

  test("truncates text exceeding MAX_CLIPBOARD_CHARS (65536)", () => {
    const originalWrite = process.stdout.write;
    let writtenData = "";
    process.stdout.write = ((chunk: any) => {
      writtenData += chunk.toString();
      return true;
    }) as any;

    try {
      const longInput = "a".repeat(70000);
      const result = copyToClipboard(longInput);
      const truncated = longInput.slice(0, 65536);
      const expectedBase64 = Buffer.from(truncated, "utf-8").toString("base64");
      const expectedOSC52 = `\x1b]52;c;${expectedBase64}\x07`;

      assert.equal(result, true);
      assert.equal(writtenData, expectedOSC52);
    } finally {
      process.stdout.write = originalWrite;
    }
  });

  test("returns false when process.stdout.write throws an error", () => {
    const originalWrite = process.stdout.write;
    process.stdout.write = (() => {
      throw new Error("stdout write error");
    }) as any;

    try {
      const result = copyToClipboard("test error");
      assert.equal(result, false);
    } finally {
      process.stdout.write = originalWrite;
    }
  });
});

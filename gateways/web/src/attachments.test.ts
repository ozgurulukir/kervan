import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  sanitizeAttachments,
  MAX_ATTACHMENTS,
  MAX_ATTACHMENT_DATA_CHARS,
  MAX_TOTAL_ATTACHMENT_DATA_CHARS,
} from "./attachments.js";

describe("sanitizeAttachments (#535)", () => {
  test("returns undefined for non-array or empty inputs", () => {
    assert.equal(sanitizeAttachments(null), undefined);
    assert.equal(sanitizeAttachments(undefined), undefined);
    assert.equal(sanitizeAttachments("not an array"), undefined);
    assert.equal(sanitizeAttachments({}), undefined);
    assert.equal(sanitizeAttachments([]), undefined);
  });

  test("accepts valid image and document attachments and strips extra keys", () => {
    const input = [
      {
        type: "image",
        evilKey: "malicious",
        source: {
          type: "base64",
          media_type: "image/png",
          data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
          extraSourceField: 123,
        },
      },
      {
        type: "document",
        source: {
          type: "base64",
          media_type: "application/pdf",
          data: "JVBERi0xLjQKJ...",
        },
      },
    ];

    const result = sanitizeAttachments(input);
    assert.ok(result);
    assert.equal(result.length, 2);
    assert.deepEqual(result[0], {
      type: "image",
      source: {
        type: "base64",
        media_type: "image/png",
        data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
      },
    });
    assert.deepEqual(result[1], {
      type: "document",
      source: {
        type: "base64",
        media_type: "application/pdf",
        data: "JVBERi0xLjQKJ...",
      },
    });
  });

  test("drops attachments with invalid type or source", () => {
    const input = [
      {
        type: "audio",
        source: { type: "base64", media_type: "audio/mp3", data: "abc" },
      },
      { type: "image", source: { type: "url", url: "https://evil.com/x.png" } },
      {
        type: "image",
        source: { type: "base64", media_type: "invalid mime", data: "abc" },
      },
      {
        type: "image",
        source: { type: "base64", media_type: "image/png", data: "" },
      },
      { type: "image" },
      null,
      123,
    ];

    assert.equal(sanitizeAttachments(input), undefined);
  });

  test("caps attachment count at MAX_ATTACHMENTS", () => {
    const input = Array.from({ length: 15 }, (_, i) => ({
      type: "image",
      source: {
        type: "base64",
        media_type: "image/png",
        data: `img-${i}`,
      },
    }));

    const result = sanitizeAttachments(input);
    assert.ok(result);
    assert.equal(result.length, MAX_ATTACHMENTS);
  });

  test("rejects attachment exceeding data size cap", () => {
    const hugeData = "a".repeat(MAX_ATTACHMENT_DATA_CHARS + 1);
    const input = [
      {
        type: "image",
        source: {
          type: "base64",
          media_type: "image/png",
          data: hugeData,
        },
      },
    ];

    assert.equal(sanitizeAttachments(input), undefined);
  });

  test("rejects MIME types outside the explicit per-type allowlist", () => {
    const input = [
      {
        type: "image",
        source: { type: "base64", media_type: "image/svg+xml", data: "abc" },
      },
      {
        type: "document",
        source: { type: "base64", media_type: "application/zip", data: "abc" },
      },
      // MIME from the other attachment family is inconsistent with `type`.
      {
        type: "image",
        source: { type: "base64", media_type: "application/pdf", data: "abc" },
      },
      {
        type: "document",
        source: { type: "base64", media_type: "image/png", data: "abc" },
      },
    ];
    assert.equal(sanitizeAttachments(input), undefined);
  });

  test("rejects payloads that are not base64", () => {
    const input = [
      {
        type: "image",
        source: {
          type: "base64",
          media_type: "image/png",
          data: "data:image/png;base64,abc",
        },
      },
    ];
    assert.equal(sanitizeAttachments(input), undefined);
  });

  test("caps aggregate payload size across all attachments", () => {
    const input = Array.from({ length: 3 }, (_, i) => ({
      type: "image",
      source: {
        type: "base64",
        media_type: "image/png",
        data: String.fromCharCode(97 + i).repeat(MAX_ATTACHMENT_DATA_CHARS),
      },
    }));
    const result = sanitizeAttachments(input);
    assert.ok(result);
    assert.equal(
      result.length,
      Math.floor(MAX_TOTAL_ATTACHMENT_DATA_CHARS / MAX_ATTACHMENT_DATA_CHARS),
    );
  });
});

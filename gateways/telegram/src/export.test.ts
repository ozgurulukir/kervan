import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  formatTranscriptToMarkdown,
  markdownToPdf,
  type TranscriptEntry,
} from "./export.js";

describe("export module", () => {
  test("formats transcript to markdown and converts to pdf", async () => {
    const entries: TranscriptEntry[] = [
      { role: "user", text: "ping", timestamp: "2026-01-01 10:00:00" },
    ];
    const markdown = formatTranscriptToMarkdown(entries, { sessionId: "s1" });
    assert.match(markdown, /## User \(2026-01-01 10:00:00\)/);
    assert.match(markdown, /\*\*Session\*\*: s1/);

    const pdfBuffer = await markdownToPdf(markdown);
    assert.ok(Buffer.isBuffer(pdfBuffer));
    assert.equal(pdfBuffer.subarray(0, 5).toString("ascii"), "%PDF-");
  });
});

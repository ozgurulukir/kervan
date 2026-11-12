import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { applyPendingAttachments } from "./cli/pendingAttachments.js";

describe("applyPendingAttachments", () => {
  test("typed payload keeps inline attachments first, then appends pending", () => {
    const inline = [{ name: "inline.txt" }];
    const pending = [{ name: "staged.md" }];
    const merged = applyPendingAttachments(
      { prompt: "summarize", attachments: [...inline] },
      pending,
    );
    assert.deepEqual(merged.attachments, [...inline, ...pending]);
    assert.equal(merged.prompt, "summarize");
  });

  test("voice payload gains staged attachments (regression: /voice dropped them)", () => {
    const pending = [{ name: "staged.md" }];
    const merged = applyPendingAttachments({ prompt: "transcript" }, pending);
    assert.deepEqual(merged.attachments, pending);
    assert.equal(merged.prompt, "transcript");
  });

  test("no pending attachments returns the payload untouched", () => {
    const payload = { prompt: "hello", attachments: [{ name: "a" }] };
    assert.equal(applyPendingAttachments(payload, []), payload);
  });
});

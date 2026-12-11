import { test, describe } from "node:test";
import assert from "node:assert";
import { MessageQueue } from "./messageQueue.js";

// ── Unit Tests ──

describe("MessageQueue", () => {
  test("enqueue and dequeue in FIFO order", () => {
    const mq = new MessageQueue();
    mq.enqueue("+1111", "first");
    mq.enqueue("+1111", "second");
    mq.enqueue("+1111", "third");

    assert.strictEqual(mq.dequeue("+1111")?.text, "first");
    assert.strictEqual(mq.dequeue("+1111")?.text, "second");
    assert.strictEqual(mq.dequeue("+1111")?.text, "third");
    assert.strictEqual(mq.dequeue("+1111"), null);
  });

  test("peek returns next item without removing it", () => {
    const mq = new MessageQueue();
    assert.strictEqual(mq.peek("+1111"), null);
    mq.enqueue("+1111", "first");
    mq.enqueue("+1111", "second");
    assert.strictEqual(mq.peek("+1111")?.text, "first");
    assert.strictEqual(mq.peek("+1111")?.text, "first");
    assert.strictEqual(mq.dequeue("+1111")?.text, "first");
    assert.strictEqual(mq.peek("+1111")?.text, "second");
  });

  test("tracks processing state", () => {
    const mq = new MessageQueue();
    assert.strictEqual(mq.isProcessing("+1111"), false);
    mq.startProcessing("+1111");
    assert.strictEqual(mq.isProcessing("+1111"), true);
    mq.finishProcessing("+1111");
    assert.strictEqual(mq.isProcessing("+1111"), false);
  });

  test("hasQueued returns correct state", () => {
    const mq = new MessageQueue();
    assert.strictEqual(mq.hasQueued("+1111"), false);
    mq.enqueue("+1111", "msg");
    assert.strictEqual(mq.hasQueued("+1111"), true);
    mq.dequeue("+1111");
    assert.strictEqual(mq.hasQueued("+1111"), false);
  });

  test("queueLength returns correct count", () => {
    const mq = new MessageQueue();
    assert.strictEqual(mq.queueLength("+1111"), 0);
    mq.enqueue("+1111", "a");
    mq.enqueue("+1111", "b");
    assert.strictEqual(mq.queueLength("+1111"), 2);
  });

  test("senders are independent", () => {
    const mq = new MessageQueue();
    mq.enqueue("+1111", "for-1");
    mq.enqueue("+2222", "for-2");
    assert.strictEqual(mq.dequeue("+1111")?.text, "for-1");
    assert.strictEqual(mq.dequeue("+2222")?.text, "for-2");
    assert.strictEqual(mq.dequeue("+1111"), null);
  });

  test("entries carry attachment blocks to the submit path (#967)", () => {
    const mq = new MessageQueue();
    const attachment = {
      type: "document",
      source: { type: "base64", media_type: "application/pdf", data: "AAAA" },
    };
    mq.enqueue("+1111", "[Document uploaded: doc.pdf]", 100, [attachment]);
    const entry = mq.dequeue("+1111");
    assert.deepStrictEqual(entry?.attachments, [attachment]);

    // Text-only entries carry no attachments key.
    mq.enqueue("+1111", "plain text");
    const plain = mq.dequeue("+1111");
    assert.strictEqual(plain?.attachments, undefined);
  });

  test("an enqueue past the attachment byte budget is rejected (#967 review)", () => {
    const mq = new MessageQueue();
    const blob = (mb: number) => ({
      type: "document",
      source: {
        type: "base64",
        media_type: "application/pdf",
        data: "A".repeat(mb * 1024 * 1024),
      },
    });
    // 64 MiB budget: one 40 MiB blob fits, a second cannot (80 MiB total,
    // serialized size slightly above the raw data — no boundary arithmetic).
    const megaBlob = blob(40);
    assert.strictEqual(
      mq.enqueue("+1111", "[Document uploaded: a.pdf]", 100, [megaBlob]),
      true,
      "the first 40 MiB blob fits",
    );
    assert.strictEqual(
      mq.enqueue("+2222", "[Document uploaded: b.pdf]", 100, [megaBlob]),
      false,
      "the enqueue that would exceed the budget is rejected",
    );
    // Rejected entries leave no residue: the budget holds exactly the one
    // accepted blob and never exceeds the cap.
    assert.ok(
      mq.currentAttachmentBytes() > 0 &&
        mq.currentAttachmentBytes() <= 64 * 1024 * 1024,
      "the budget never goes over the cap",
    );
  });

  test("settled entries release their budget back; dequeue alone does not (#967 review, #1040)", () => {
    const mq = new MessageQueue();
    const attachment = {
      type: "document",
      source: {
        type: "base64",
        media_type: "application/pdf",
        data: "A".repeat(40 * 1024 * 1024),
      },
    };
    assert.strictEqual(
      mq.enqueue("+1111", "[Document uploaded: a.pdf]", 100, [attachment]),
      true,
    );
    assert.strictEqual(
      mq.enqueue("+1111", "[Document uploaded: b.pdf]", 100, [attachment]),
      false,
      "two 40 MiB blobs exceed the budget while both are queued",
    );
    // #1040: dequeue alone does NOT release the charge — the entry's
    // blobs are still in memory while its turn runs, so the budget
    // must keep counting them until the turn settles.
    const drained = mq.dequeue("+1111");
    assert.ok(drained);
    assert.ok(
      mq.currentAttachmentBytes() > 0,
      "the in-flight entry keeps its charge after dequeue",
    );
    assert.strictEqual(
      mq.enqueue("+1111", "[Document uploaded: b.pdf]", 100, [attachment]),
      false,
      "the freed-by-dequeue budget cannot be reused mid-turn",
    );
    mq.settleEntry(drained);
    assert.strictEqual(
      mq.currentAttachmentBytes(),
      0,
      "settling the turn releases the charged bytes",
    );
    assert.strictEqual(
      mq.enqueue("+1111", "[Document uploaded: b.pdf]", 100, [attachment]),
      true,
      "after the settle the same blob fits again",
    );
  });

  test("unshift restores a dequeued entry at the head without double-charging (#1040)", () => {
    const mq = new MessageQueue();
    const attachment = {
      type: "document",
      source: {
        type: "base64",
        data: "A".repeat(1024),
        media_type: "application/pdf",
      },
    };
    mq.enqueue("+1111", "first", 100, [attachment]);
    mq.enqueue("+1111", "second", 100);
    const entry = mq.dequeue("+1111");
    assert.ok(entry);
    const charged = entry.attachmentBytes ?? 0;
    assert.ok(charged > 0);
    assert.strictEqual(
      mq.currentAttachmentBytes(),
      charged,
      "dequeue keeps the charge held for the in-flight entry",
    );
    mq.unshift(entry);
    assert.strictEqual(mq.peek("+1111")?.text, "first");
    assert.strictEqual(
      mq.currentAttachmentBytes(),
      charged,
      "unshift neither releases nor double-charges: the charge was never dropped",
    );
    assert.strictEqual(mq.dequeue("+1111")?.text, "first");
    assert.strictEqual(mq.dequeue("+1111")?.text, "second");
    mq.settleEntry(entry);
    assert.strictEqual(mq.currentAttachmentBytes(), 0);
    mq.settleEntry(entry);
    assert.strictEqual(
      mq.currentAttachmentBytes(),
      0,
      "settleEntry is idempotent: a second settle releases nothing",
    );
  });
});

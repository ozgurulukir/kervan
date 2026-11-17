/**
 * Per-chat queue ownership (#471): peek must not remove a message, and a cap
 * must be observable so the gateway can give a clear "queue full" notice.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import { ChatQueue } from "./chatQueue.js";

test("peek returns the next message without dequeuing it", () => {
  const q = new ChatQueue();
  q.enqueue(1, "first");
  q.enqueue(1, "second");
  assert.equal(q.peek(1), "first");
  assert.equal(q.peek(1), "first");
  assert.equal(q.length(1), 2);
  assert.equal(q.dequeue(1), "first");
  assert.equal(q.peek(1), "second");
  assert.equal(q.length(1), 1);
});

test("length and hasQueued track the queue independently of processing state", () => {
  const q = new ChatQueue();
  assert.equal(q.length(7), 0);
  assert.equal(q.hasQueued(7), false);
  q.enqueue(7, "a");
  q.startProcessing(7);
  assert.equal(q.isProcessing(7), true);
  assert.equal(q.length(7), 1);
  assert.equal(q.hasQueued(7), true);
  q.dequeue(7);
  assert.equal(q.length(7), 0);
  assert.equal(q.hasQueued(7), false);
  q.finishProcessing(7);
  assert.equal(q.isProcessing(7), false);
});

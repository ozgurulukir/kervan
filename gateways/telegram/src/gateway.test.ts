import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  createThinkingPreviewFlusher,
  resolveThinkingPreviewMode,
  type ThinkingPreviewMode,
} from "./gateway.js";

/**
 * Test harness for the 💭 Thought flusher: a sent-message log plus fake
 * accumulator/resolver maps wired through the same deps shape main() uses.
 */
function makeHarness(mode: ThinkingPreviewMode) {
  const sent: { chatId: number; text: string }[] = [];
  const accs = new Map<number, string>();
  const resolvers = new Map<number, () => void>();
  const flusher = createThinkingPreviewFlusher({
    mode,
    sendMessage: async (chatId: number, text: string) => {
      sent.push({ chatId, text });
    },
    hasPendingResolver: (id) => resolvers.has(id),
    clearAccumulator: (id) => {
      accs.delete(id);
    },
  });
  return { flusher, sent, accs, resolvers };
}

describe("createThinkingPreviewFlusher", () => {
  test("capped (default): one preview per turn, fresh budget next turn", async () => {
    const { flusher, sent, accs, resolvers } = makeHarness("capped");
    resolvers.set(1, () => {});
    accs.set(1, "thinking away");

    await flusher.flush(1, accs.get(1));
    assert.equal(sent.length, 1);
    assert.equal(accs.has(1), false);

    // Same turn again: budget spent, nothing sent, accumulator still dropped.
    await flusher.flush(1, "more thinking");
    assert.equal(sent.length, 1);
    assert.equal(accs.has(1), false);
    assert.equal(flusher.isSent(1), true);

    // New turn: budget restored, the next preview goes out.
    flusher.beginTurn(1);
    accs.set(1, "thinking again");
    await flusher.flush(1, accs.get(1));
    assert.equal(sent.length, 2);
    assert.equal(accs.has(1), false);
  });

  test("off: never sends, accumulator dropped on every flush", async () => {
    const { flusher, sent, accs, resolvers } = makeHarness("off");
    // Pending resolver, so the off branch itself is what discards — the
    // no-resolver discard is the foreign-discard test's job.
    resolvers.set(1, () => {});
    await flusher.flush(1, "first");
    await flusher.flush(1, "second");
    assert.equal(sent.length, 0);
    assert.equal(accs.has(1), false);
  });

  test("all: legacy behavior — one send per transition", async () => {
    const { flusher, sent, resolvers } = makeHarness("all");

    // The resolver guard applies in every mode: register the pending
    // resolver like main() does before any flush can send.
    resolvers.set(1, () => {});
    await flusher.flush(1, "first");
    await flusher.flush(1, "second");
    assert.equal(sent.length, 2);

    // Guard stays active in `all` mode: without a resolver (foreign/late
    // event) the preview is dropped, even in legacy mode.
    resolvers.delete(1);
    await flusher.flush(1, "third");
    assert.equal(sent.length, 2);
  });

  test("foreign discard: no resolver drops the preview without spending budget", async () => {
    const { flusher, sent, accs, resolvers } = makeHarness("capped");

    // No pending resolver (foreign/late event): silently discard.
    await flusher.flush(1, "foreign thinking");
    assert.equal(sent.length, 0);
    assert.equal(accs.has(1), false);
    assert.equal(flusher.isSent(1), false); // budget NOT consumed

    // With a resolver present, the very next flush still sends.
    resolvers.set(1, () => {});
    await flusher.flush(1, "own thinking");
    assert.equal(sent.length, 1);
  });

  test("empty or missing accumulator never sends", async () => {
    const { flusher, sent, resolvers } = makeHarness("capped");
    resolvers.set(1, () => {});
    await flusher.flush(1, undefined);
    await flusher.flush(1, "");
    assert.equal(sent.length, 0);
  });

  test("endTurn drops the spent budget for cleanup paths", async () => {
    const { flusher, resolvers } = makeHarness("capped");
    resolvers.set(1, () => {});
    // Await the flush so the budget is actually spent before endTurn —
    // a fire-and-forget flush is still suspended inside sendMessage here.
    await flusher.flush(1, "thinking");
    assert.equal(flusher.isSent(1), true);
    flusher.endTurn(1);
    assert.equal(flusher.isSent(1), false);
  });
});

describe("resolveThinkingPreviewMode", () => {
  test("BAOCLAW_TG_THINKING maps onto the preview policy", () => {
    assert.equal(resolveThinkingPreviewMode(undefined), "capped");
    assert.equal(resolveThinkingPreviewMode("off"), "off");
    assert.equal(resolveThinkingPreviewMode("all"), "all");
    assert.equal(resolveThinkingPreviewMode("first"), "capped");
    assert.equal(resolveThinkingPreviewMode("junk"), "capped");
  });
});

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";
import {
  createThinkingPreviewFlusher,
  downloadTelegramFile,
  redactTelegramToken,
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
  test("degrades smartui fences before emitting Telegram thinking previews (#898)", async () => {
    const { flusher, sent, resolvers } = makeHarness("capped");
    resolvers.set(1, () => {});
    const thinking =
      'A & B <tag>:\n```smartui\n{"root":"a","elements":{"a":{"type":"Card","props":{"title":"Status"}}}}\n```\nDone.';

    await flusher.flush(1, thinking);
    assert.equal(sent.length, 1);
    assert.doesNotMatch(sent[0].text, /```smartui/);
    assert.doesNotMatch(sent[0].text, /"elements"/);
    assert.match(sent[0].text, /A &amp; B &lt;tag&gt;:/);
  });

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

  test("concurrent flush() calls in capped mode send at most once (#677)", async () => {
    const sent: { chatId: number; text: string }[] = [];
    const accs = new Map<number, string>([[1, "long thinking block"]]);
    const resolvers = new Map<number, () => void>([[1, () => {}]]);
    const flusher = createThinkingPreviewFlusher({
      mode: "capped",
      sendMessage: async (chatId: number, text: string) => {
        await new Promise((r) => setTimeout(r, 20));
        sent.push({ chatId, text });
      },
      hasPendingResolver: (id) => resolvers.has(id),
      clearAccumulator: (id) => {
        accs.delete(id);
      },
    });

    await Promise.all(
      Array.from({ length: 5 }, () => flusher.flush(1, accs.get(1))),
    );
    assert.equal(sent.length, 1);
    assert.equal(accs.has(1), false);
    assert.equal(flusher.isSent(1), true);
  });
});

describe("resolveThinkingPreviewMode", () => {
  test("KERVAN_TG_THINKING maps onto the preview policy", () => {
    assert.equal(resolveThinkingPreviewMode(undefined), "capped");
    assert.equal(resolveThinkingPreviewMode("off"), "off");
    assert.equal(resolveThinkingPreviewMode("all"), "all");
    assert.equal(resolveThinkingPreviewMode("first"), "capped");
    assert.equal(resolveThinkingPreviewMode("junk"), "capped");
  });
});

// Static egress-proxy wiring guard (issue #133): main() is a live daemon
// wiring that unit tests cannot execute, so assert its structure instead —
// every outbound call must ride the shared proxied fetch from proxyFetch.ts.
describe("egress proxy wiring (static)", () => {
  const GATEWAY_SRC = readFileSync(
    new URL("./gateway.ts", import.meta.url),
    "utf-8",
  );

  test("Bot transport is constructed with the proxied fetch", () => {
    assert.match(
      GATEWAY_SRC,
      /new Bot\(config\.token, \{ fetch: telegramFetch \}\)/,
    );
    assert.match(
      GATEWAY_SRC,
      /import \{ createProxiedFetch, describeProxy \} from "\.\/proxyFetch\.js"/,
    );
  });

  test("both file downloads ride the wrapper; no bare fetch call remains", () => {
    assert.equal(
      GATEWAY_SRC.match(/fetchFn: telegramFetch/g)?.length,
      2,
      "document and photo downloads must both use the proxied fetch",
    );
    assert.doesNotMatch(GATEWAY_SRC, /await fetch\(/);
  });

  test("a malformed proxy fails startup before any connection is made", () => {
    // The proxy resolution must happen inside main()'s fail-fast try/catch,
    // before daemon discovery and Bot construction.
    const setupIdx = GATEWAY_SRC.indexOf("createProxiedFetch(config.proxy)");
    const daemonIdx = GATEWAY_SRC.indexOf("connectToDaemon()");
    const botIdx = GATEWAY_SRC.indexOf("new Bot(");
    assert.ok(setupIdx > -1 && daemonIdx > -1);
    assert.ok(
      setupIdx < daemonIdx,
      "proxy resolution must run before daemon discovery",
    );
    assert.ok(
      setupIdx < botIdx,
      "proxy resolution must run before Bot construction",
    );
  });
});

// Static escalation-push wiring guard (issue #159): main() cannot run under
// unit tests, so assert its structure — the feed tailer must be armed with
// the resolved operator chat and torn down on shutdown.
describe("escalation push wiring (static)", () => {
  const GATEWAY_SRC = readFileSync(
    new URL("./gateway.ts", import.meta.url),
    "utf-8",
  );

  test("main arms the escalation push from the shared module", () => {
    assert.match(
      GATEWAY_SRC,
      /import \{\s*resolveEscalationChat,\s*startEscalationPush,\s*type EscalationPushHandle,\s*\} from "\.\/escalations\.js"/,
    );
    assert.match(
      GATEWAY_SRC,
      /startEscalationPush\(\{\s*kervanHome:/,
      "the push must be armed with an explicit KERVAN_HOME",
    );
    assert.match(GATEWAY_SRC, /resolveEscalationChat\(config\)/);
  });

  test("shutdown stops the escalation watcher", () => {
    const shutdownIdx = GATEWAY_SRC.indexOf(
      "const shutdown = (signal: string)",
    );
    const stopIdx = GATEWAY_SRC.indexOf("escalationPush?.stop();");
    assert.ok(shutdownIdx > -1 && stopIdx > -1);
    assert.ok(
      stopIdx > shutdownIdx,
      "escalationPush?.stop() must live inside the shutdown handler",
    );
  });
});

// Static turn-session wiring guard (#959): main() cannot run under unit
// tests, so assert the migration's shape — turn lifecycle delegates to
// the shared TurnSession and the hand-rolled resolver/accumulator state
// machine is gone (admission stays in ChatQueue).
describe("turn session wiring (static, #959)", () => {
  const GATEWAY_SRC = readFileSync(
    new URL("./gateway.ts", import.meta.url),
    "utf-8",
  );

  test("turn lifecycle delegates to TurnSession", () => {
    assert.match(GATEWAY_SRC, /new TurnSession<number>/);
    assert.match(GATEWAY_SRC, /turnSession\?\.handleStreamEvent\(params\)/);
    assert.match(GATEWAY_SRC, /turnSession\?\.setClientId\(next\)/);
    assert.match(GATEWAY_SRC, /onSettled: \(chatId, result\) =>/);
  });

  test("hand-rolled turn state is gone", () => {
    assert.doesNotMatch(GATEWAY_SRC, /resultResolvers/);
    assert.doesNotMatch(GATEWAY_SRC, /const accumulators =/);
    assert.doesNotMatch(GATEWAY_SRC, /activeChatId/);
    assert.doesNotMatch(GATEWAY_SRC, /async function processMessage/);
  });
});

describe("downloadTelegramFile & redactTelegramToken (#753)", () => {
  test("redactTelegramToken replaces all occurrences of the bot token", () => {
    const token = "123456:ABC-DEF_secret";
    const err = `request to https://api.telegram.org/file/bot${token}/doc.pdf failed (${token})`;
    const safe = redactTelegramToken(err, token);
    assert.equal(safe.includes(token), false);
    assert.equal(
      safe,
      "request to https://api.telegram.org/file/bot[REDACTED]/doc.pdf failed ([REDACTED])",
    );
  });

  test("rejects before fetching when declaredSize exceeds maxBytes", async () => {
    let called = false;
    const fetchFn = (async () => {
      called = true;
      return new Response("ok");
    }) as unknown as typeof fetch;
    await assert.rejects(
      () =>
        downloadTelegramFile("https://example.test/file", {
          fetchFn,
          maxBytes: 100,
          declaredSize: 200,
        }),
      /too large/i,
    );
    assert.equal(called, false);
  });

  test("aborts streaming download when body exceeds maxBytes and passes AbortSignal", async () => {
    let receivedSignal: AbortSignal | undefined;
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(new Uint8Array(60));
        controller.enqueue(new Uint8Array(60));
        controller.close();
      },
    });
    const fetchFn = (async (_url: string, init?: RequestInit) => {
      receivedSignal = init?.signal ?? undefined;
      return new Response(stream, { status: 200 });
    }) as unknown as typeof fetch;

    await assert.rejects(
      () =>
        downloadTelegramFile("https://example.test/file", {
          fetchFn,
          maxBytes: 100,
          timeoutMs: 5_000,
        }),
      /too large/i,
    );
    assert.ok(receivedSignal instanceof AbortSignal);
  });
});

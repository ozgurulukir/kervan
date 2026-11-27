import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, test } from "node:test";
import {
  createEscalationPump,
  formatEscalation,
  isMailboxEscalation,
  makeFeedTailReader,
  parseFeedChunk,
  resolveEscalationChat,
  startEscalationPush,
  type EscalationPushHandle,
  type MailboxEscalationRecord,
} from "./escalations.js";

/** A feed row shaped like the daemon's `mailbox.escalation` lines. */
function escalationRow(overrides: Partial<MailboxEscalationRecord> = {}) {
  return {
    ts: "2026-10-17T00:00:00Z",
    kind: "mailbox.escalation",
    node: "alpha-1",
    correlation_id: "msg-42",
    reason: "expired",
    type: "context_handoff",
    ...overrides,
  };
}

describe("isMailboxEscalation", () => {
  test("accepts only mailbox.escalation rows", () => {
    assert.equal(isMailboxEscalation(escalationRow()), true);
    assert.equal(
      isMailboxEscalation(escalationRow({ kind: "mailbox.delivered" })),
      false,
    );
    assert.equal(
      isMailboxEscalation(escalationRow({ kind: "session.wake" })),
      false,
    );
    assert.equal(isMailboxEscalation({ kind: null }), false);
    assert.equal(isMailboxEscalation("mailbox.escalation"), false);
    assert.equal(isMailboxEscalation(null), false);
    assert.equal(isMailboxEscalation(undefined), false);
  });
});

describe("formatEscalation", () => {
  test("renders reason, node, message id and type", () => {
    const text = formatEscalation(escalationRow());
    assert.match(text, /^⚠️ Envelope lost \(expired\)$/m);
    assert.match(text, /^Node: alpha-1$/m);
    assert.match(text, /^Message: msg-42$/m);
    assert.match(text, /^Type: context_handoff$/m);
  });

  test("degrades gracefully on missing fields", () => {
    const text = formatEscalation({ kind: "mailbox.escalation" });
    assert.match(text, /Envelope lost \(unknown\)/);
    assert.doesNotMatch(text, /Node:/);
    assert.doesNotMatch(text, /Message:/);
    assert.doesNotMatch(text, /Type:/);
  });

  test("keeps every reason token verbatim", () => {
    for (const reason of [
      "expired",
      "stale",
      "inbox_overflow",
      "outbound_evicted",
    ]) {
      const text = formatEscalation(escalationRow({ reason }));
      assert.match(text, new RegExp(`Envelope lost \\(${reason}\\)`));
    }
  });
});

describe("resolveEscalationChat", () => {
  test("explicit knob wins over the allowlist", () => {
    assert.equal(
      resolveEscalationChat({
        escalationChatId: 777,
        allowedChatIds: [111, 222],
      }),
      777,
    );
  });

  test("falls back to the first allowed chat", () => {
    assert.equal(
      resolveEscalationChat({
        escalationChatId: null,
        allowedChatIds: [111, 222],
      }),
      111,
    );
  });

  test("non-integer or unsafe knob values fall through to the fallback", () => {
    for (const bad of [NaN, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
      assert.equal(
        resolveEscalationChat({ escalationChatId: bad, allowedChatIds: [111] }),
        111,
      );
    }
  });

  test("no knob and empty allowlist yields null", () => {
    assert.equal(
      resolveEscalationChat({ escalationChatId: null, allowedChatIds: [] }),
      null,
    );
  });
});

describe("parseFeedChunk", () => {
  test("splits complete lines and buffers the partial tail", () => {
    const first = parseFeedChunk("", '{"a":1}\n{"a":2}\n{"a"');
    assert.deepEqual(first.lines, ['{"a":1}', '{"a":2}']);
    assert.equal(first.rest, '{"a"');

    const second = parseFeedChunk(first.rest, ":3}\n");
    assert.deepEqual(second.lines, ['{"a":3}']);
    assert.equal(second.rest, "");
  });

  test("skips blank lines", () => {
    const parsed = parseFeedChunk("", '\n\n{"a":1}\n\n');
    assert.deepEqual(parsed.lines, ['{"a":1}']);
    assert.equal(parsed.rest, "");
  });
});

/**
 * Offset-aware fake tail reader over an in-memory file image (hermetic):
 * `text` is the whole file, and reads return only the part past `offset`,
 * exactly like the real byte-tail reader for ASCII content.
 */
function fakeReader(state: { text: string; size: number }) {
  return {
    readNew: async (path: string, offset: number) =>
      path === "/feed/live.jsonl"
        ? { text: state.text.slice(offset), size: state.size }
        : null,
  };
}

function makePump(state: { text: string; size: number }, extra = {}) {
  const pushed: string[] = [];
  const errors: unknown[] = [];
  const pump = createEscalationPump({
    feedPath: "/feed/live.jsonl",
    reader: fakeReader(state),
    push: async (message: string) => {
      pushed.push(message);
    },
    onError: (err: unknown) => {
      errors.push(err);
    },
    ...extra,
  });
  return { pump, pushed, errors };
}

describe("createEscalationPump", () => {
  test("pushes only escalation rows, formatted, across several lines", async () => {
    const state = {
      text:
        JSON.stringify(escalationRow()) +
        "\n" +
        JSON.stringify({ kind: "mailbox.delivered", node: "x" }) +
        "\nnot json at all\n" +
        JSON.stringify(
          escalationRow({ correlation_id: "msg-43", reason: "stale" }),
        ) +
        "\n",
      size: 200,
    };
    const { pump, pushed, errors } = makePump(state);
    assert.equal(await pump.poll(), 2);
    assert.equal(pushed.length, 2);
    assert.match(pushed[0], /Envelope lost \(expired\)/);
    assert.match(pushed[0], /Message: msg-42/);
    assert.match(pushed[1], /Envelope lost \(stale\)/);
    assert.equal(errors.length, 0);
  });

  test("holds a partial line until its remainder arrives", async () => {
    const row = JSON.stringify(escalationRow());
    const state = { text: row.slice(0, 20), size: 20 };
    const { pump, pushed } = makePump(state);
    assert.equal(await pump.poll(), 0);
    assert.equal(pushed.length, 0);

    state.text = row + "\n";
    state.size = row.length + 1;
    assert.equal(await pump.poll(), 1);
    assert.equal(pushed.length, 1);
  });

  test("suppresses redelivered escalations (same correlation id + reason)", async () => {
    const row = JSON.stringify(escalationRow());
    const state = {
      text: row + "\n" + row + "\n",
      size: 2 * row.length + 2,
    };
    const { pump, pushed } = makePump(state);
    assert.equal(await pump.poll(), 1);
    assert.equal(pump.seenCount(), 1);
    // Same message id but a different reason is a distinct loss — pushed.
    state.text += JSON.stringify(escalationRow({ reason: "stale" })) + "\n";
    state.size += 40;
    assert.equal(await pump.poll(), 1);
    assert.equal(pushed.length, 2);
  });

  test("evicts the oldest dedupe entry beyond the capacity", async () => {
    const row = JSON.stringify(escalationRow());
    const other = JSON.stringify(escalationRow({ correlation_id: "msg-99" }));
    const state = { text: row + "\n", size: row.length + 1 };
    const { pump, pushed } = makePump(state, { dedupeCapacity: 1 });
    assert.equal(await pump.poll(), 1);
    state.text += other + "\n";
    state.size += other.length + 1;
    assert.equal(await pump.poll(), 1);
    assert.equal(pump.seenCount(), 1); // capacity 1: msg-42 was evicted
    // Re-delivery of the evicted event is pushed again.
    state.text += row + "\n";
    state.size += row.length + 1;
    await pump.poll();
    assert.equal(pushed.length, 3);
  });

  test("delivery failures are logged, never thrown; later events still push", async () => {
    const state = {
      text:
        JSON.stringify(escalationRow()) +
        "\n" +
        JSON.stringify(escalationRow({ correlation_id: "msg-43" })) +
        "\n",
      size: 200,
    };
    const errors: unknown[] = [];
    let fail = true;
    const pushed: string[] = [];
    const pump = createEscalationPump({
      feedPath: "/feed/live.jsonl",
      reader: fakeReader(state),
      push: async (message: string) => {
        if (fail) throw new Error("telegram down");
        pushed.push(message);
      },
      onError: (err: unknown) => {
        errors.push(err);
      },
    });
    assert.equal(await pump.poll(), 0); // nothing thrown
    assert.equal(errors.length, 2);
    fail = false;
    state.text +=
      JSON.stringify(escalationRow({ correlation_id: "msg-44" })) + "\n";
    state.size += 50;
    assert.equal(await pump.poll(), 1);
    assert.equal(pushed.length, 1);
  });

  test("rotation (size shrinks below offset) resets the tail", async () => {
    const row = JSON.stringify(escalationRow());
    const filler = "x".repeat(5000);
    const state = { text: filler + "\n", size: 5001 };
    const { pump, pushed } = makePump(state);
    assert.equal(await pump.poll(), 0); // offset now tracks 5001
    // Daemon rotated: fresh live.jsonl holds one new event, size way below
    // the previously tracked offset.
    state.text = row + "\n";
    state.size = row.length + 1;
    assert.equal(await pump.poll(), 1);
    assert.equal(pushed.length, 1);
  });

  test("seekToEnd skips existing history", async () => {
    const state = {
      text: JSON.stringify(escalationRow()) + "\n",
      size: 100,
    };
    const { pump, pushed } = makePump(state);
    await pump.seekToEnd();
    assert.equal(await pump.poll(), 0);
    assert.equal(pushed.length, 0);
  });

  test("poll waits for a pending startup seek (no history replay)", async () => {
    const state = {
      text: JSON.stringify(escalationRow()) + "\n",
      size: 100,
    };
    const { pump, pushed } = makePump(state);
    // Seek registered but not yet settled: poll must wait for it instead of
    // reading from offset 0 and replaying the whole feed.
    const seek = pump.seekToEnd();
    assert.equal(await pump.poll(), 0);
    assert.equal(pushed.length, 0);
    await seek;
  });

  test("missing feed file is a silent no-op", async () => {
    const pump = createEscalationPump({
      feedPath: "/feed/absent.jsonl",
      reader: {
        readNew: async () => null,
      },
      push: async () => {},
    });
    await pump.seekToEnd();
    assert.equal(await pump.poll(), 0);
  });
});

describe("makeFeedTailReader", () => {
  test("reads appended bytes from a real tempdir file and reports size", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-esc-"));
    try {
      const feedPath = path.join(dir, "live.jsonl");
      const firstLine = '{"kind":"session.wake"}\n';
      fs.writeFileSync(feedPath, firstLine);
      const reader = makeFeedTailReader();
      const first = await reader.readNew(feedPath, 0);
      assert.equal(first?.size, firstLine.length);
      assert.equal(first?.text, firstLine);
      assert.deepEqual(await reader.readNew(feedPath, firstLine.length), {
        text: "",
        size: firstLine.length,
        bytesRead: 0,
      });
      assert.equal(await reader.readNew(path.join(dir, "nope.jsonl"), 0), null);
      const secondLine = '{"kind":"mailbox.escalation"}\n';
      fs.appendFileSync(feedPath, secondLine);
      const second = await reader.readNew(feedPath, firstLine.length);
      assert.equal(second?.text, secondLine);
      assert.equal(second?.size, firstLine.length + secondLine.length);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("startEscalationPush wiring", () => {
  test("tails the events dir: pre-existing rows stay history, appends push", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-push-"));
    let handle: EscalationPushHandle | null = null;
    try {
      const eventsDir = path.join(home, "events");
      fs.mkdirSync(eventsDir);
      const feedPath = path.join(eventsDir, "live.jsonl");
      fs.writeFileSync(feedPath, JSON.stringify(escalationRow()) + "\n");

      const pushed: { chatId: number; text: string }[] = [];
      handle = startEscalationPush({
        kervanHome: home,
        chatId: 555,
        sendMessage: async (chatId: number, text: string) => {
          pushed.push({ chatId, text });
        },
        log: () => {},
        debounceMs: 10,
        retryMs: 50,
      });
      // Give seekToEnd a moment, then append a fresh escalation.
      await new Promise((r) => setTimeout(r, 50));
      fs.appendFileSync(
        feedPath,
        JSON.stringify(escalationRow({ correlation_id: "msg-live" })) + "\n",
      );
      const deadline = Date.now() + 2000;
      while (pushed.length === 0 && Date.now() < deadline) {
        await new Promise((r) => setTimeout(r, 20));
      }
      assert.equal(pushed.length, 1, "exactly the appended escalation pushes");
      assert.equal(pushed[0].chatId, 555);
      assert.match(pushed[0].text, /Message: msg-live/);

      handle.stop();
      fs.appendFileSync(
        feedPath,
        JSON.stringify(escalationRow({ correlation_id: "msg-after-stop" })) +
          "\n",
      );
      await new Promise((r) => setTimeout(r, 80));
      assert.equal(pushed.length, 1, "stopped handle no longer pushes");
    } finally {
      // Never leak the watcher, even on assertion failure.
      handle?.stop();
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  test("armWatch survives a missing events dir (retry path does not throw)", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-none-"));
    let handle: EscalationPushHandle | null = null;
    try {
      handle = startEscalationPush({
        kervanHome: home,
        chatId: 1,
        sendMessage: async () => {},
        log: () => {},
        debounceMs: 5,
        retryMs: 10,
      });
      handle.stop();
      assert.ok(true);
    } finally {
      handle?.stop();
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("feed generation recovery (#181)", () => {
  test("a throwing onError never poisons the memoized seek or kills the pump", async () => {
    let failReads = true;
    const state = { text: "", size: 0 };
    let handlerCalls = 0;
    const pump = createEscalationPump({
      feedPath: "/feed/live.jsonl",
      reader: {
        readNew: async (_path: string, offset: number) => {
          if (failReads) throw new Error("io glitch");
          return { text: state.text.slice(offset), size: state.size };
        },
      },
      push: async () => {},
      // The poisoning trap: the handler itself throws inside the catch.
      onError: () => {
        handlerCalls += 1;
        throw new Error("handler boom");
      },
    });
    // The seek read fails AND the handler throws: the memoized promise must
    // still resolve — previously it rejected forever and every later poll
    // died awaiting it.
    await pump.seekToEnd();
    assert.equal(handlerCalls, 1);
    failReads = false;
    state.text =
      '{"kind":"mailbox.escalation","correlation_id":"m1","reason":"stale"}\n';
    state.size = state.text.length;
    assert.equal(await pump.poll(), 1, "the pump keeps delivering");
  });

  test("recreate-after-delete: a fresh feed at size ≥ the stale offset re-syncs", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-recreate-"));
    try {
      const feedPath = path.join(dir, "live.jsonl");
      const first =
        JSON.stringify(escalationRow({ correlation_id: "m1" })) + "\n";
      fs.writeFileSync(feedPath, first);
      const reader = makeFeedTailReader();
      const pushed: string[] = [];
      const pump = createEscalationPump({
        feedPath,
        reader,
        push: async (message: string) => {
          pushed.push(message);
        },
      });
      assert.equal(await pump.poll(), 1);
      // Delete the feed, then recreate it LARGER than the stale offset with
      // the new escalation inside the first generation's byte range — the
      // byte offset alone cannot see the generation change, so the poll
      // must treat a missing feed as a fresh generation.
      fs.rmSync(feedPath);
      assert.equal(await pump.poll(), 0);
      const recreated =
        JSON.stringify(escalationRow({ correlation_id: "m2" })) +
        "\n" +
        "x".repeat(first.length);
      assert.ok(
        Buffer.byteLength(recreated) >= Buffer.byteLength(first),
        "test setup: the recreated feed must not be a shrink",
      );
      fs.writeFileSync(feedPath, recreated);
      assert.equal(
        await pump.poll(),
        1,
        "the recreated generation must be re-read from byte 0",
      );
      assert.ok(pushed.some((m) => m.includes("m2")));
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("rotation-reset with the real reader: decoder state drops with the dead generation", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-rot-"));
    try {
      const feedPath = path.join(dir, "live.jsonl");
      // Generation 1 ends mid-UTF-8-sequence: the trailing 0xC3 byte leaves
      // pending state in the stream decoder. A pad line keeps generation 1
      // strictly larger than generation 2 so the switch is a shrink.
      const gen1 = Buffer.from(
        '{"kind":"mailbox.escalation","correlation_id":"m1","reason":"stale"}\n' +
          '{"pad":"' +
          "x".repeat(160) +
          '"}\n',
        "utf8",
      );
      const gen1Tail = Buffer.from([0xc3]);
      fs.writeFileSync(feedPath, Buffer.concat([gen1, gen1Tail]));
      const reader = makeFeedTailReader();
      const pushed: string[] = [];
      const pump = createEscalationPump({
        feedPath,
        reader,
        push: async (message: string) => {
          pushed.push(message);
        },
      });
      assert.equal(await pump.poll(), 1);
      // Rotate to a SHORTER fresh generation whose first line carries
      // multi-byte characters: without the decoder reset the pending 0xC3
      // corrupts the first decoded character and the line stops parsing.
      const gen2 =
        JSON.stringify(
          escalationRow({ correlation_id: "m2", node: "nödé-2" }),
        ) + "\n";
      assert.ok(
        Buffer.byteLength(gen2) < gen1.length + gen1Tail.length,
        "test setup: rotation must be a shrink",
      );
      fs.rmSync(feedPath);
      fs.writeFileSync(feedPath, gen2);
      assert.equal(await pump.poll(), 1, "the rotated generation parses");
      assert.ok(
        pushed.some((m) => m.includes("nödé-2")),
        "multi-byte node text survives the generation switch",
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("startEscalationPush with no state root", () => {
  // Regression (#669): a null root must disable the pump rather than tail a
  // cwd-relative `./events/live.jsonl`. The feed is planted inside a tempdir
  // that is chdir'd into — a cwd fallback would push the appended row, so the
  // assertion is not a mere "nothing happened".
  test("stays off, logs once, and never tails a cwd-relative feed", async () => {
    const logged: string[] = [];
    const pushed: string[] = [];
    const cwd = process.cwd();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-noroot-"));
    fs.mkdirSync(path.join(dir, "events"));
    const feed = path.join(dir, "events", "live.jsonl");
    fs.writeFileSync(feed, JSON.stringify(escalationRow()) + "\n");
    process.chdir(dir);
    try {
      const handle = startEscalationPush({
        kervanHome: null,
        chatId: 999,
        sendMessage: async (_chatId: number, text: string) => {
          pushed.push(text);
        },
        log: (line: string) => logged.push(line),
        debounceMs: 5,
        retryMs: 5,
      });
      try {
        // Appended after start: pre-existing rows are history for a live pump,
        // so only a real tail would push this one.
        fs.appendFileSync(
          feed,
          JSON.stringify(escalationRow({ correlation_id: "msg-live" })) + "\n",
        );
        await new Promise((r) => setTimeout(r, 60));
        assert.deepEqual(pushed, []);
        assert.equal(logged.length, 1);
        assert.match(logged[0]!, /no state root/i);
      } finally {
        handle.stop();
      }
    } finally {
      process.chdir(cwd);
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("makeFeedTailReader & pump UTF-8 byte offset (#753)", () => {
  test("advances offset by bytesRead when a multi-byte UTF-8 sequence is split across polls", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-utf8-"));
    const feed = path.join(dir, "live.jsonl");
    const pushed: string[] = [];
    const pump = createEscalationPump({
      feedPath: feed,
      reader: makeFeedTailReader(),
      push: async (msg) => {
        pushed.push(msg);
      },
    });
    try {
      const fullLine = Buffer.from(
        JSON.stringify(
          escalationRow({ node: "节点-🚀", correlation_id: "u1" }),
        ) + "\n",
        "utf8",
      );
      // Split right inside the 4-byte 🚀 emoji sequence.
      const emojiIdx = fullLine.indexOf(Buffer.from("🚀", "utf8"));
      assert.ok(emojiIdx > 0);
      fs.writeFileSync(feed, fullLine.subarray(0, emojiIdx + 2));
      assert.equal(await pump.poll(), 0);

      fs.appendFileSync(feed, fullLine.subarray(emojiIdx + 2));
      assert.equal(await pump.poll(), 1);
      assert.equal(pushed.length, 1);
      assert.match(pushed[0]!, /Node: 节点-🚀/);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

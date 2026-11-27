import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  BUSY_SETTLE_MESSAGES,
  daemonTurnBusy,
  isBusyRefusal,
  orphanTerminal,
  watchOrphanTurn,
} from "./orphanTurn.js";

/** Resolve on the first frame the watch sends, or reject on timeout. */
function firstFrame(start: (send: (f: string) => void) => () => void) {
  return new Promise<{ frame: string; stop: () => void }>((resolve) => {
    let stop = () => {};
    stop = start((frame) => resolve({ frame, stop }));
  });
}

describe("daemonTurnBusy (#741)", () => {
  test("passes the daemon's answer through", async () => {
    const busy = await daemonTurnBusy({
      request: async () => ({ turn_busy: true }),
    });
    assert.equal(busy, true);
    const idle = await daemonTurnBusy({
      request: async () => ({ turn_busy: false }),
    });
    assert.equal(idle, false);
  });

  test("an older daemon is unknown, never idle", async () => {
    // A daemon that predates the field would otherwise read as "no turn
    // running" — the exact lie this change exists to remove.
    assert.equal(await daemonTurnBusy({ request: async () => ({}) }), null);
    assert.equal(await daemonTurnBusy({ request: async () => null }), null);
  });

  test("a failed probe is unknown, never idle", async () => {
    assert.equal(
      await daemonTurnBusy({
        request: async () => {
          throw new Error("socket gone");
        },
      }),
      null,
    );
  });
});

describe("isBusyRefusal (#741)", () => {
  test("the daemon's code is the protocol", () => {
    assert.equal(isBusyRefusal({ code: -32001 }), true);
    assert.equal(isBusyRefusal({ code: -32002 }), false);
    assert.equal(isBusyRefusal(new Error("boom")), false);
  });

  test("prose is only a fallback for a reworded upstream", () => {
    // A refusal misread as a plain failure leaves the tab unlocked and its next
    // message eaten, so the fallback stays.
    assert.equal(
      isBusyRefusal(new Error("session busy: another client is submitting")),
      true,
    );
  });
});

describe("watchOrphanTurn (#741)", () => {
  test("settles the tab once the daemon reports the run over", async () => {
    const { frame, stop } = await firstFrame((send) =>
      watchOrphanTurn({
        poll: async () => false,
        send,
        isLive: () => true,
        intervalMs: 1,
      }),
    );
    stop();
    const parsed = JSON.parse(frame) as {
      type: string;
      data: { type: string; code: string; message: string };
    };
    assert.equal(parsed.type, "stream");
    assert.equal(parsed.data.type, "error");
    assert.equal(parsed.data.code, "orphan_turn_lost");
    assert.match(parsed.data.message, /gateway was restarting/);
  });

  test("keeps watching while the daemon still reports a turn", async () => {
    let polls = 0;
    const sent: string[] = [];
    const stop = watchOrphanTurn({
      poll: async () => {
        polls++;
        return polls < 3;
      },
      send: (f) => sent.push(f),
      isLive: () => true,
      intervalMs: 1,
    });
    await new Promise((r) => setTimeout(r, 40));
    stop();
    assert.ok(polls >= 3, `kept polling (${polls})`);
    assert.equal(sent.length, 1, "one terminal, then it stopped");
    assert.match(sent[0], /orphan_turn_lost/);
  });

  test("an unanswerable probe is not an answer", async () => {
    // Unknown must not settle the tab: a daemon that cannot be reached says
    // nothing about whether the run is over.
    const sent: string[] = [];
    const stop = watchOrphanTurn({
      poll: async () => null,
      send: (f) => sent.push(f),
      isLive: () => true,
      intervalMs: 1,
      capMs: 10_000,
    });
    await new Promise((r) => setTimeout(r, 30));
    stop();
    assert.deepEqual(sent, []);
  });

  test("gives up at the cap instead of watching forever", async () => {
    const start = Date.now();
    const { frame, stop } = await firstFrame((send) =>
      watchOrphanTurn({
        poll: async () => true,
        send,
        isLive: () => true,
        intervalMs: 1,
        capMs: 5,
        now: () => (Date.now() - start > 5 ? start + 10_000 : start),
      }),
    );
    stop();
    assert.match(frame, /orphan_turn_cap/);
  });

  test("a dead tab stops the polling", async () => {
    let polls = 0;
    const sent: string[] = [];
    const stop = watchOrphanTurn({
      poll: async () => {
        polls++;
        return true;
      },
      send: (f) => sent.push(f),
      isLive: () => false,
      intervalMs: 1,
    });
    await new Promise((r) => setTimeout(r, 20));
    stop();
    assert.ok(polls <= 1, "no polling after the tab went away");
    assert.deepEqual(sent, [], "and nothing is sent to it");
  });

  test("the words belong to the case that armed it", async () => {
    // The same watch settles a reattached orphan and a turned-away tab; only the
    // message differs, and the second must not claim a restart happened.
    const { frame, stop } = await firstFrame((send) =>
      watchOrphanTurn({
        poll: async () => false,
        send,
        isLive: () => true,
        intervalMs: 1,
        ...BUSY_SETTLE_MESSAGES,
      }),
    );
    stop();
    assert.match(frame, /turn_over/);
    assert.match(frame, /blocking this session is over/);
    assert.doesNotMatch(frame, /restarting/);
  });

  test("stop() before the first tick sends nothing", async () => {
    const sent: string[] = [];
    const stop = watchOrphanTurn({
      poll: async () => false,
      send: (f) => sent.push(f),
      isLive: () => true,
      intervalMs: 1,
    });
    stop();
    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(sent, []);
  });

  test("the frame is the one the client's error handler already settles on", () => {
    const parsed = JSON.parse(orphanTerminal("boom", "x")) as {
      type: string;
      data: { type: string; code: string; message: string };
    };
    assert.deepEqual(parsed, {
      type: "stream",
      data: { type: "error", code: "x", message: "boom" },
    });
  });
});

import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  BUSY_SETTLE_MESSAGES,
  daemonTurnState,
  isBusyRefusal,
  orphanTerminal,
  watchOrphanTurn,
} from "./orphanTurn.js";
import { watchBusySettle } from "./server.js";
import type { SessionInfoResult } from "kervan-ipc";

/**
 * Partial/legacy daemon answers, cast to the protocol result they arrive
 * as: the fakes simulate older daemons whose `session.info` predates
 * fields of `SessionInfoResult`, which is exactly what the runtime
 * guards in `daemonTurnState` exist for.
 */
const asInfo = (v: unknown): SessionInfoResult => v as SessionInfoResult;

/** Resolve on the first frame the watch sends, or reject on timeout. */
function firstFrame(start: (send: (f: string) => void) => () => void) {
  return new Promise<{ frame: string; stop: () => void }>((resolve) => {
    let stop = () => {};
    stop = start((frame) => resolve({ frame, stop }));
  });
}

describe("daemonTurnState (#741)", () => {
  test("passes the daemon's answer through", async () => {
    const busy = await daemonTurnState({
      request: async () => asInfo({ turn_busy: true, session_id: "home" }),
    });
    assert.equal(busy.busy, true);
    assert.equal(busy.sessionId, "home");
    const idle = await daemonTurnState({
      request: async () =>
        asInfo({ turn_busy: false, session_id: "abc123-web" }),
    });
    assert.equal(idle.busy, false);
    assert.equal(idle.sessionId, "abc123-web", "the daemon's own key");
  });

  test("an older daemon is unknown, never idle", async () => {
    // A daemon that predates the field would otherwise read as "no turn
    // running" — the exact lie this change exists to remove.
    assert.deepEqual(
      await daemonTurnState({ request: async () => asInfo({}) }),
      {
        busy: null,
        sessionId: null,
      },
    );
    assert.deepEqual(await daemonTurnState({ request: async () => null }), {
      busy: null,
      sessionId: null,
    });
  });

  test("a failed probe is unknown, never idle", async () => {
    assert.deepEqual(
      await daemonTurnState({
        request: async () => {
          throw new Error("socket gone");
        },
      }),
      { busy: null, sessionId: null },
    );
  });

  test("the probe is bounded, because the init frame waits on it", async () => {
    // `session.info` can park behind a compaction; an unbounded probe would hold
    // the whole init frame for the client's 30 s default (#741 review).
    let seen: number | undefined;
    await daemonTurnState(
      {
        request: async (_m, _p, timeoutMs) => {
          seen = timeoutMs;
          return asInfo({ turn_busy: false, session_id: "home" });
        },
      },
      3000,
    );
    assert.equal(seen, 3000);
  });
});

describe("watchBusySettle (#741)", () => {
  /** The slice of `ws` the watch touches, and the frames it sent. */
  function fakeSocket() {
    const sent: string[] = [];
    return {
      sent,
      ws: {
        readyState: 1,
        send: (frame: string) => sent.push(frame),
      } as unknown as Parameters<typeof watchBusySettle>[1],
    };
  }

  test("settles the turned-away tab when the daemon's lock frees", async () => {
    // The end-to-end shape a `-32001` leaves behind: the run belongs to another
    // connection, so nothing on this socket will ever send a terminal. The watch
    // asks the daemon instead, and synthesizes one.
    const { sent, ws } = fakeSocket();
    const answers = [
      { turn_busy: true, session_id: "home" },
      { turn_busy: true, session_id: "home" },
      { turn_busy: false, session_id: "home" },
    ];
    const ipc = {
      request: async () => answers.shift() ?? { turn_busy: false },
    } as unknown as Parameters<typeof watchBusySettle>[0];
    const stop = watchBusySettle(ipc, ws, 5);
    await new Promise((r) => setTimeout(r, 200));
    stop();
    assert.equal(sent.length, 1, "exactly one terminal");
    const frame = JSON.parse(sent[0]) as {
      type: string;
      data: { type: string; code: string };
    };
    assert.equal(frame.type, "stream");
    assert.equal(frame.data.type, "error");
    assert.equal(frame.data.code, "turn_over");
  });

  test("a daemon that cannot be asked is not an idle daemon", async () => {
    // Unknown must never settle the tab: it would unlock into the same -32001.
    const { sent, ws } = fakeSocket();
    const ipc = {
      request: async () => {
        throw new Error("socket gone");
      },
    } as unknown as Parameters<typeof watchBusySettle>[0];
    const stop = watchBusySettle(ipc, ws, 5);
    await new Promise((r) => setTimeout(r, 100));
    stop();
    assert.deepEqual(sent, []);
  });

  test("it stops with the socket", async () => {
    const { sent, ws } = fakeSocket();
    const ipc = {
      request: async () => ({ turn_busy: false }),
    } as unknown as Parameters<typeof watchBusySettle>[0];
    const stop = watchBusySettle(ipc, ws, 5);
    (ws as unknown as { readyState: number }).readyState = 3;
    await new Promise((r) => setTimeout(r, 100));
    stop();
    assert.deepEqual(sent, [], "a closed tab is not written to");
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
    // Wait for the terminal frame instead of sleeping a fixed 40 ms: the suite
    // runs files in parallel and a 1 ms timer chain is starved for longer than
    // that on a loaded machine (observed at one poll). Waiting on the outcome
    // also asserts it, rather than racing it.
    const deadline = Date.now() + 2000;
    while (sent.length === 0 && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 5));
    }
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

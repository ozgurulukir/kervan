import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { SessionTurnRegistry } from "./sessionTurns.js";
import { resolveTurnInit } from "./turnInit.js";

function deps(
  turns: SessionTurnRegistry,
  overrides: Partial<Parameters<typeof resolveTurnInit>[0]> = {},
) {
  const sent: string[] = [];
  const warnings: string[] = [];
  return {
    sent,
    warnings,
    deps: {
      turns,
      sessionId: "home",
      daemonBusy: null,
      send: (f: string) => sent.push(f),
      isLive: () => true,
      probe: async () => null,
      warn: (m: string) => warnings.push(m),
      ...overrides,
    },
  };
}

describe("resolveTurnInit (#741)", () => {
  test("a session this process never saw is answered by the daemon", () => {
    const turns = new SessionTurnRegistry();
    const busy = deps(turns, { daemonBusy: true });
    const init = resolveTurnInit(busy.deps);
    init.stop();
    assert.equal(init.active, true, "busy while the daemon says so");
    assert.equal(init.outcome, null);
    // The orphan branch has no owner connection to tap: it watches instead.
    assert.equal(busy.warnings.length, 1);
    assert.match(busy.warnings[0], /never saw/);

    const idle = deps(new SessionTurnRegistry(), { daemonBusy: false });
    const idleInit = resolveTurnInit(idle.deps);
    idleInit.stop();
    assert.equal(idleInit.active, false);
    assert.deepEqual(idle.warnings, [], "nothing to watch");
  });

  test("unknown to both is unknown, not idle", () => {
    // The field is omitted rather than sent as false: the browser keeps its
    // own guess instead of dropping the busy flag of a turn it cannot see.
    const { deps: d } = deps(new SessionTurnRegistry(), { daemonBusy: null });
    const init = resolveTurnInit(d);
    init.stop();
    assert.equal(init.active, undefined);
  });

  test("a drained record does not answer for the daemon", () => {
    // A refused submit leaves a record with nothing pending; that is not a
    // claim about the daemon's lock, and it must not suppress the probe or the
    // watch (#741 review, F1).
    const turns = new SessionTurnRegistry();
    turns.begin("home");
    turns.end("home");
    const busy = deps(turns, { daemonBusy: true });
    const init = resolveTurnInit(busy.deps);
    init.stop();
    assert.equal(init.active, true, "the daemon's answer is used");
    assert.equal(busy.warnings.length, 1, "and the tab is watched");
  });

  test("a run this process started reports active and taps the stream", () => {
    const turns = new SessionTurnRegistry();
    turns.begin("home");
    const { sent, deps: d } = deps(turns, { daemonBusy: false });
    const init = resolveTurnInit(d);
    assert.equal(init.active, true, "the record wins over the probe");
    turns.broadcast("home", '{"frame":1}');
    assert.deepEqual(sent, ['{"frame":1}']);
    init.stop();
    turns.broadcast("home", '{"frame":2}');
    assert.equal(sent.length, 1, "and the tap is released");
  });

  test("a detached outcome rides along exactly once", () => {
    const turns = new SessionTurnRegistry();
    turns.begin("home");
    turns.recordTerminal("home", "error", true);
    turns.end("home");
    const first = resolveTurnInit(deps(turns, { daemonBusy: false }).deps);
    first.stop();
    assert.equal(first.active, false);
    assert.equal(first.outcome, "error");
    const second = resolveTurnInit(deps(turns).deps);
    second.stop();
    assert.equal(second.outcome, null, "consumed by the read");
  });

  test("init is synchronous after the probe: no await between tap and reply", () => {
    // The whole point of resolving the probe in the caller: the browser must
    // not be told the turn state and then miss a frame that landed in a gap.
    const turns = new SessionTurnRegistry();
    turns.begin("home");
    const { sent, deps: d } = deps(turns);
    const init = resolveTurnInit(d);
    turns.broadcast("home", '{"type":"stream"}');
    assert.equal(init.active, true);
    assert.deepEqual(sent, ['{"type":"stream"}']);
    init.stop();
  });
});

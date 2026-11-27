/**
 * The detached observer's cap (#651, #741).
 *
 * A socket that closes mid-turn keeps its IPC connection attached so the run can
 * finish, and a tab that reattached onto that run listens on the session record's
 * sinks. The cap has to settle it THERE — under the key the RUN began with. The
 * first cut of #741 broadcast under the shared session id instead, which reaches
 * no record at all, so the tab stayed busy forever and nothing failed.
 */
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { DETACHED_CAP_CODE, armDetachedCap } from "./detachedObserver.js";
import { SessionTurnRegistry } from "./sessionTurns.js";

const KEY = "/home/op/proj\u0000web";

/** A registry with one live run on `key`, and a sink tapping it. */
function running(key: string) {
  const turns = new SessionTurnRegistry();
  const got: string[] = [];
  turns.begin(key);
  turns.subscribe(key, (frame) => got.push(frame));
  return { turns, got };
}

const warn = () => {};

describe("armDetachedCap (#651, #741)", () => {
  test("settles the reattached tab under the key its run began with", async () => {
    const { turns, got } = running(KEY);
    const released: string[] = [];
    armDetachedCap(
      {
        key: KEY,
        turns,
        release: () => released.push("yes"),
        session: "web",
        warn,
      },
      5,
    ).unref();
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(got.length, 1, "the sink heard exactly one terminal");
    const frame = JSON.parse(got[0]) as {
      type: string;
      data: { type: string; code: string };
    };
    assert.equal(frame.type, "stream");
    assert.equal(frame.data.code, DETACHED_CAP_CODE);
    assert.deepEqual(released, ["yes"], "the observer lets the IPC go");
    assert.equal(
      turns.isActive(KEY),
      true,
      "the cap settles the tab, it does not pretend the run ended",
    );
  });

  test("the key is the one captured at arm time, not whatever is current later", async () => {
    // A `/projects` switch re-keys the connection mid-life. A getter would read
    // the NEW key when the timer fires and settle a record it never watched,
    // stranding the tab that is actually tapped on this run.
    const { turns, got } = running(KEY);
    const armed = { key: KEY };
    armDetachedCap(
      { key: armed.key, turns, release: () => {}, session: "web", warn },
      5,
    ).unref();
    armed.key = "switched-to-another-session";
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(got.length, 1, "the tapped run was settled");
    assert.match(got[0], /detached_turn_cap/);
  });

  test("a sink on another session of the SAME registry hears nothing", async () => {
    // One registry, two live sessions: the key is what separates them, so a cap
    // that broadcast to the wrong one has to show up here.
    const turns = new SessionTurnRegistry();
    const mine: string[] = [];
    const other: string[] = [];
    turns.begin(KEY);
    turns.begin("home");
    turns.subscribe(KEY, (frame) => mine.push(frame));
    turns.subscribe("home", (frame) => other.push(frame));
    armDetachedCap(
      { key: KEY, turns, release: () => {}, session: "web", warn },
      5,
    ).unref();
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(mine.length, 1);
    assert.deepEqual(other, [], "another session's tab is not settled");
  });

  test("the cap does not fire before it elapses", async () => {
    const { turns, got } = running(KEY);
    const timer = armDetachedCap(
      { key: KEY, turns, release: () => {}, session: "web", warn },
      60_000,
    );
    timer.unref();
    await new Promise((r) => setTimeout(r, 30));
    clearTimeout(timer);
    assert.deepEqual(got, []);
  });
});

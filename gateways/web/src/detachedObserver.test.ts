/**
 * The detached observer's cap (#651, #741).
 *
 * A socket that closes mid-turn keeps its IPC connection attached so the run can
 * finish, and a tab that reattached onto that run listens on the session record's
 * sinks. The cap has to settle it there — under the key the RUN began with. The
 * first cut of #741 broadcast under the shared session id instead, which reaches
 * no record at all, so the tab stayed busy forever and nothing failed.
 */
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { DETACHED_CAP_CODE, armDetachedCap } from "./detachedObserver.js";
import { SessionTurnRegistry } from "./sessionTurns.js";

const KEY = "/home/op/proj\u0000web";

describe("armDetachedCap (#651, #741)", () => {
  test("settles the reattached tab under the key its run began with", async () => {
    const turns = new SessionTurnRegistry();
    const got: string[] = [];
    turns.begin(KEY);
    turns.subscribe(KEY, (frame) => got.push(frame));
    const released: string[] = [];
    armDetachedCap(
      {
        key: () => KEY,
        turns,
        release: () => released.push("released"),
        session: "web",
        warn: () => {},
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
    assert.deepEqual(released, ["released"], "the observer lets the IPC go");
  });

  test("a key that moved still settles the run, and only that run", async () => {
    // A `/projects` switch re-keys the connection mid-life; the cap must settle
    // the record the run actually began under, not whatever is current now.
    const turns = new SessionTurnRegistry();
    const got: string[] = [];
    turns.begin(KEY);
    turns.subscribe(KEY, (frame) => got.push(frame));
    let current = "switched-to-another-session";
    armDetachedCap(
      {
        key: () => current,
        turns,
        release: () => {},
        session: "web",
        warn: () => {},
      },
      5,
    ).unref();
    current = "switched-again";
    await new Promise((r) => setTimeout(r, 50));
    assert.deepEqual(got, [], "the current key's sinks are not this run's");
  });

  test("the cap does not fire before it elapses", async () => {
    const turns = new SessionTurnRegistry();
    const got: string[] = [];
    turns.begin(KEY);
    turns.subscribe(KEY, (frame) => got.push(frame));
    const timer = armDetachedCap(
      {
        key: () => KEY,
        turns,
        release: () => {},
        session: "web",
        warn: () => {},
      },
      60_000,
    );
    timer.unref();
    await new Promise((r) => setTimeout(r, 30));
    clearTimeout(timer);
    assert.deepEqual(got, []);
  });
});

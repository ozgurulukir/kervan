import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  createPendingTurnTracker,
  isOwnStreamEvent,
  mayForwardTerminalEvent,
} from "./streamOwnership.js";

describe("isOwnStreamEvent", () => {
  const own = 7;

  test("accepts an event stamped with this connection's id", () => {
    assert.equal(
      isOwnStreamEvent({ type: "result", client_id: own }, own),
      true,
    );
  });

  test("drops an event stamped with a foreign id (other tab)", () => {
    assert.equal(
      isOwnStreamEvent({ type: "result", client_id: 9 }, own),
      false,
    );
  });

  test("drops an untagged event while an id is known (background run)", () => {
    assert.equal(isOwnStreamEvent({ type: "assistant_chunk" }, own), false);
  });

  test("legacy daemon (no id assigned) keeps accept-all behavior", () => {
    assert.equal(isOwnStreamEvent({ type: "result" }, null), true);
    assert.equal(
      isOwnStreamEvent({ type: "result", client_id: 9 }, null),
      true,
    );
  });

  test("rejects non-object params", () => {
    assert.equal(isOwnStreamEvent(null, own), false);
    assert.equal(isOwnStreamEvent("result", own), false);
    assert.equal(isOwnStreamEvent(undefined, null), false);
  });

  test("non-numeric stamps never match a numeric id", () => {
    assert.equal(isOwnStreamEvent({ client_id: "7" }, own), false);
    assert.equal(isOwnStreamEvent({ client_id: true }, own), false);
  });
});

describe("mayForwardTerminalEvent", () => {
  test("forwards terminal events while a turn is in flight", () => {
    assert.equal(mayForwardTerminalEvent({ type: "result" }, 7, true), true);
    assert.equal(mayForwardTerminalEvent({ type: "error" }, 7, true), true);
  });

  test("drops late terminal events with no in-flight turn", () => {
    assert.equal(mayForwardTerminalEvent({ type: "result" }, 7, false), false);
    assert.equal(mayForwardTerminalEvent({ type: "error" }, 7, false), false);
  });

  test("non-terminal events pass regardless of pending state", () => {
    assert.equal(
      mayForwardTerminalEvent({ type: "assistant_chunk" }, 7, false),
      true,
    );
    assert.equal(
      mayForwardTerminalEvent({ type: "state_update" }, 7, false),
      true,
    );
  });

  test("legacy daemon keeps unconditional terminal forwarding", () => {
    assert.equal(
      mayForwardTerminalEvent({ type: "result" }, null, false),
      true,
    );
    assert.equal(mayForwardTerminalEvent({ type: "error" }, null, false), true);
  });

  test("handles non-object params", () => {
    assert.equal(mayForwardTerminalEvent(null, 7, false), true);
    assert.equal(mayForwardTerminalEvent(undefined, 7, true), true);
  });
});

describe("createPendingTurnTracker", () => {
  test("keeps the guard active while any in-flight RPC remains", () => {
    // Regression (wedge): a second action that the daemon rejects as
    // "session busy" settles while the turn it interrupted is still
    // streaming — the terminal guard must stay active for the surviving
    // run, whose own terminal event un-busies the tab.
    const turns = createPendingTurnTracker();
    turns.begin(); // submit in flight
    turns.begin(); // compact arrives mid-turn, daemon rejects it immediately
    turns.end(); // compact RPC settles with the error
    assert.equal(turns.hasPending(), true);
    turns.end(); // submit RPC settles
    assert.equal(turns.hasPending(), false);
  });

  test("a single begin/end cycle clears the guard", () => {
    const turns = createPendingTurnTracker();
    turns.begin();
    assert.equal(turns.hasPending(), true);
    turns.end();
    assert.equal(turns.hasPending(), false);
  });

  test("end() without begin() keeps the guard inactive", () => {
    const turns = createPendingTurnTracker();
    turns.end();
    assert.equal(turns.hasPending(), false);
  });
});

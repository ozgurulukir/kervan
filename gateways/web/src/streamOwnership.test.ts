import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  createPendingTurnTracker,
  mayForwardTerminalEvent,
} from "./streamOwnership.js";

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

import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { isOwnStreamEvent } from "./streamOwnership.js";

describe("isOwnStreamEvent", () => {
  const own = 7;

  test("accepts an event stamped with this connection's id", () => {
    assert.equal(
      isOwnStreamEvent({ type: "result", client_id: own }, own),
      true,
    );
  });

  test("accepts an id of 0 (not treated as absent)", () => {
    assert.equal(isOwnStreamEvent({ type: "result", client_id: 0 }, 0), true);
  });

  test("drops an event stamped with a foreign id (other client)", () => {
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

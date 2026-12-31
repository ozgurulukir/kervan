/**
 * NotificationDispatch.flush drain semantics (#1511 follow-up): flush must
 * wait until the queue is EMPTY, not merely until the tail captured at call
 * time settles. A frame dispatched while a flush awaits chains behind that
 * snapshot; with a one-shot snapshot the verdict read right after flush
 * missed a late-arriving terminal `error` event.
 *
 * Hermetic: in-memory dispatch only — no daemon, socket, or store.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { NotificationDispatch } from "./clientNotifications.js";

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

const tick = () => new Promise<void>((r) => setImmediate(r));

describe("NotificationDispatch.flush (#1511)", () => {
  test("flush(method) drains a frame dispatched while the flush awaits", async () => {
    const dispatch = new NotificationDispatch();
    const gateA = deferred();
    const gateB = deferred();
    let lastError: string | null = null;

    dispatch.on("stream/event", async (params: any) => {
      if (params.type === "permission_request") await gateA.promise;
      if (params.type === "error") {
        await gateB.promise;
        lastError = params.message;
      }
    });

    dispatch.dispatch("stream/event", { type: "permission_request" });
    await tick(); // permission handler is running, awaiting gateA

    const flushPromise = dispatch.flush("stream/event");
    let flushSettled = false;
    void flushPromise.then(() => {
      flushSettled = true;
    });

    // The terminal error arrives DURING the flush await and chains behind
    // the snapshot tail; its handler then waits on gateB.
    dispatch.dispatch("stream/event", {
      type: "error",
      message: "provider 5xx",
    });
    gateA.resolve();
    await tick();
    await tick();
    // The error handler has started but not finished: flush must NOT have
    // resolved yet (a snapshot flush resolves here and the verdict misses
    // the error).
    assert.equal(flushSettled, false, "flush resolved before queue drained");
    assert.equal(lastError, null);

    gateB.resolve();
    await flushPromise;
    assert.equal(flushSettled, true);
    assert.equal(
      lastError,
      "provider 5xx",
      "verdict after flush must observe the late error",
    );
  });

  test("flush() without a method drains late arrivals on every queue", async () => {
    const dispatch = new NotificationDispatch();
    const gate = deferred();
    let ran = false;

    dispatch.on("stream/event", async (params: any) => {
      if (params.type === "hold") await gate.promise;
      if (params.type === "error") ran = true;
    });

    dispatch.dispatch("stream/event", { type: "hold" });
    await tick();
    const flushPromise = dispatch.flush();
    dispatch.dispatch("stream/event", { type: "error" });
    gate.resolve();

    await flushPromise;
    assert.equal(ran, true, "all-method flush must drain chained frames");
  });

  test("flush on an empty queue resolves immediately", async () => {
    const dispatch = new NotificationDispatch();
    await dispatch.flush("stream/event");
    await dispatch.flush();
  });
});

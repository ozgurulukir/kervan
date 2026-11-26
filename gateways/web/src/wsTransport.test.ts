/**
 * Outbound transport hygiene: backpressure refusal and the liveness sweep.
 * Both behaviours only show up under a client that stopped draining, so they
 * are pinned here against fake sockets with an injected scheduler.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import type { WebSocket } from "ws";
import {
  CLOSE_BACKPRESSURE,
  MAX_BUFFERED_BYTES,
  hardenSocket,
  startHeartbeat,
} from "./wsTransport.js";

interface FakeSocket {
  readyState: number;
  bufferedAmount: number;
  sent: string[];
  closed: Array<{ code?: number; reason?: string }>;
  pinged: number;
  terminated: number;
  throwOnSend?: boolean;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  ping(): void;
  terminate(): void;
  on(event: string, cb: (...args: unknown[]) => void): void;
  emit(event: string): void;
}

const fakeSocket = (over: Partial<FakeSocket> = {}): FakeSocket => {
  const listeners: Record<string, Array<(...args: unknown[]) => void>> = {};
  const sock: FakeSocket = {
    readyState: 1,
    bufferedAmount: 0,
    sent: [],
    closed: [],
    pinged: 0,
    terminated: 0,
    send(data) {
      if (sock.throwOnSend) throw new Error("EPIPE");
      sock.sent.push(data);
    },
    close(code, reason) {
      sock.closed.push({ code, reason });
      sock.readyState = 3;
    },
    ping() {
      sock.pinged += 1;
    },
    terminate() {
      sock.terminated += 1;
      sock.readyState = 3;
    },
    on(event, cb) {
      (listeners[event] ??= []).push(cb);
    },
    emit(event) {
      for (const cb of listeners[event] ?? []) cb();
    },
    ...over,
  };
  return sock;
};

const asWs = (sock: FakeSocket) => sock as unknown as WebSocket;

describe("backpressure guard installed on the socket", () => {
  test("queues a frame on a healthy socket", () => {
    const sock = fakeSocket();
    hardenSocket(asWs(sock));
    sock.send("frame");
    assert.deepEqual(sock.sent, ["frame"]);
    assert.equal(sock.closed.length, 0);
  });

  test("closes instead of queueing past the buffer ceiling", () => {
    const warnings: string[] = [];
    const sock = fakeSocket({ bufferedAmount: MAX_BUFFERED_BYTES + 1 });
    hardenSocket(asWs(sock), { warn: (m) => warnings.push(m) });
    sock.send("frame");
    assert.deepEqual(sock.sent, [], "the frame must not reach the transport");
    assert.equal(sock.closed.length, 1);
    assert.equal(sock.closed[0].code, CLOSE_BACKPRESSURE);
    assert.equal(warnings.length, 1);
    assert.match(warnings[0], /backpressure/);
  });

  test("a stalled client warns once, not once per refused frame", () => {
    const warnings: string[] = [];
    const sock = fakeSocket({ bufferedAmount: MAX_BUFFERED_BYTES + 1 });
    hardenSocket(asWs(sock), { warn: (m) => warnings.push(m) });
    sock.send("a");
    sock.send("b");
    assert.equal(warnings.length, 1);
  });

  test("the ceiling is configurable per socket", () => {
    const sock = fakeSocket({ bufferedAmount: 10 });
    hardenSocket(asWs(sock), { maxBufferedBytes: 5, warn: () => {} });
    sock.send("frame");
    assert.deepEqual(sock.sent, []);
    assert.equal(sock.closed.length, 1);
  });

  test("a socket that is no longer open is skipped, not escalated", () => {
    // A closing socket is not a backpressure event — the close is already in
    // flight, and escalating would mask the real reason it left.
    const sock = fakeSocket({
      readyState: 3,
      bufferedAmount: MAX_BUFFERED_BYTES * 4,
    });
    hardenSocket(asWs(sock));
    sock.send("frame");
    assert.equal(sock.closed.length, 0);
    assert.deepEqual(sock.sent, []);
  });

  test("a throw from the raw send() is contained", () => {
    const sock = fakeSocket({ throwOnSend: true });
    hardenSocket(asWs(sock));
    assert.doesNotThrow(() => sock.send("frame"));
  });

  test("installing the guard twice does not double-wrap", () => {
    // A second hardenSocket must not capture its own wrapper as the raw send
    // (that would recurse or double-count the buffer).
    const sock = fakeSocket();
    hardenSocket(asWs(sock));
    sock.send("hello world");
    hardenSocket(asWs(sock));
    sock.send("hello again");
    assert.deepEqual(sock.sent, ["hello world", "hello again"]);
  });
});

describe("heartbeat sweep", () => {
  /** Deterministic scheduler: nothing fires until the test pulls the trigger. */
  const manualSchedule = () => {
    const pending: Array<() => void> = [];
    let cancelled = 0;
    return {
      schedule: (fn: () => void) => {
        pending.push(fn);
        return 0 as unknown as ReturnType<typeof setInterval>;
      },
      cancel: () => {
        cancelled += 1;
      },
      sweep: () => pending[pending.length - 1](),
      get cancelled() {
        return cancelled;
      },
    };
  };

  test("pings live sockets and terminates one that misses two sweeps", () => {
    const live = fakeSocket();
    const dead = fakeSocket();
    hardenSocket(asWs(live));
    hardenSocket(asWs(dead));

    const plan = manualSchedule();
    const stop = startHeartbeat(
      { clients: new Set([asWs(live), asWs(dead)]) },
      { schedule: plan.schedule, cancel: plan.cancel, warn: () => {} },
    );

    // Sweep 1: both are pinged and take their first strike.
    plan.sweep();
    assert.equal(live.pinged, 1);
    assert.equal(dead.pinged, 1);
    assert.equal(dead.terminated, 0);

    // The live socket answers; the dead one takes a second strike but is still
    // granted the documented grace — one missed pong is not enough.
    live.emit("pong");
    plan.sweep();
    assert.equal(dead.terminated, 0);
    assert.equal(dead.pinged, 2);

    // Third sweep: the dead socket has now missed two pongs in a row.
    plan.sweep();
    assert.equal(dead.terminated, 1);
    assert.equal(live.terminated, 0);
    // The live socket keeps getting pinged, never terminated.
    assert.equal(live.pinged, 3);

    stop();
    assert.equal(plan.cancelled, 1);
  });

  test("an answered ping clears the pending mark", () => {
    const sock = fakeSocket();
    hardenSocket(asWs(sock));
    const plan = manualSchedule();
    const stop = startHeartbeat(
      { clients: new Set([asWs(sock)]) },
      { schedule: plan.schedule, cancel: plan.cancel, warn: () => {} },
    );
    plan.sweep(); // ping, first strike
    sock.emit("pong"); // the answer clears it
    plan.sweep(); // must ping again, not terminate
    plan.sweep();
    assert.equal(sock.terminated, 0);
    assert.equal(sock.pinged, 3);
    stop();
  });
});

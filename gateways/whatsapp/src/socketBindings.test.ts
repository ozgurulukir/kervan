/** #1201: socket replacement disposes old bindings before installing new ones. */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  SocketBindingRegistry,
  notifySocketReplacement,
  removeSocketListener,
  type SocketListener,
} from "./socketBindings.js";
import { WhatsAppGateway } from "./gateway.js";

function fakeSocket() {
  const listeners = new Map<string, SocketListener[]>();
  const removed: Array<[string, SocketListener]> = [];
  const sock = {
    ev: {
      on: (event: string, listener: SocketListener) => {
        const current = listeners.get(event) ?? [];
        current.push(listener);
        listeners.set(event, current);
      },
      off: (event: string, listener: SocketListener) => {
        removed.push([event, listener]);
        const current = (listeners.get(event) ?? []).filter(
          (l) => l !== listener,
        );
        listeners.set(event, current);
      },
    },
  };
  return {
    sock,
    removed,
    fire: (event: string, payload: unknown) => {
      for (const listener of listeners.get(event) ?? []) listener(payload);
    },
    count: (event: string) => (listeners.get(event) ?? []).length,
  };
}

describe("socket replacement bindings (#1201)", () => {
  test("bindInbound disposes the previous socket's listener", () => {
    const registry = new SocketBindingRegistry();
    const old = fakeSocket();
    const next = fakeSocket();
    const seen: unknown[] = [];
    let oldCalls = 0;
    let nextCalls = 0;
    registry.bindInbound(old.sock, "messages.upsert", () => {
      oldCalls += 1;
    });
    registry.bindInbound(next.sock, "messages.upsert", (payload) => {
      nextCalls += 1;
      seen.push(payload);
    });
    assert.equal(old.count("messages.upsert"), 0);
    assert.equal(old.removed.length, 1);
    old.fire("messages.upsert", { from: "old" });
    next.fire("messages.upsert", { from: "next" });
    assert.equal(oldCalls, 0);
    assert.equal(nextCalls, 1);
    assert.deepEqual(seen, [{ from: "next" }]);
    registry.disposeAll();
    assert.equal(next.count("messages.upsert"), 0);
  });

  test("bindStream replaces the previous unsubscribe", () => {
    const registry = new SocketBindingRegistry();
    let disposed = 0;
    registry.bindStream(() => {
      disposed += 1;
    });
    registry.bindStream(() => {
      disposed += 10;
    });
    assert.equal(disposed, 1);
    registry.disposeAll();
    assert.equal(disposed, 11);
  });

  test("removeSocketListener is a no-op for a socket without an emitter", () => {
    const listener: SocketListener = () => {};
    removeSocketListener({}, "messages.upsert", listener);
  });

  test("notify fires only for a real, current socket replacement", () => {
    const a = {};
    const b = {};
    const replacements: unknown[] = [];
    const handler = (sock: unknown) => replacements.push(sock);
    notifySocketReplacement(null, a, () => true, handler);
    notifySocketReplacement(a, a, () => true, handler);
    notifySocketReplacement(a, b, () => false, handler);
    assert.deepEqual(replacements, []);
    notifySocketReplacement(a, b, () => true, handler);
    assert.deepEqual(replacements, [b]);
    notifySocketReplacement(a, b, () => true, null);
    assert.deepEqual(replacements, [b]);
  });

  test("gateway rebind moves the inbound listener to the replacement socket", () => {
    const gateway = new WhatsAppGateway() as any;
    const old = fakeSocket();
    const next = fakeSocket();
    const seen: unknown[] = [];
    gateway.setupInboundHandler(old.sock);
    gateway.processIncomingMessage = async (_sock: unknown, msg: unknown) => {
      seen.push(msg);
    };
    gateway.rebindSocketHandlers(next.sock);

    assert.equal(old.count("messages.upsert"), 0);
    assert.equal(next.count("messages.upsert"), 1);
    assert.equal(gateway.streamSock, next.sock);
    next.fire("messages.upsert", { messages: [{ key: { id: "new" } }] });
    assert.deepEqual(seen, [{ key: { id: "new" } }]);
    old.fire("messages.upsert", { messages: [{ key: { id: "old" } }] });
    assert.equal(seen.length, 1);
  });
});

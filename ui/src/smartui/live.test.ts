import { createRoot, onCleanup } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { DatasetStore } from "./live";
import type { FrameListener, Transport, WireFrame } from "../transport/types";

class FakeTransport implements Transport {
  readonly sent: WireFrame[] = [];
  private readonly listeners = new Set<FrameListener>();
  failSends = 0;

  connect(): void {}
  close(): void {}
  send(frame: WireFrame | string): void {
    if (this.failSends > 0) {
      this.failSends--;
      throw new Error("transport not open");
    }
    const parsed =
      typeof frame === "string" ? (JSON.parse(frame) as WireFrame) : frame;
    this.sent.push(parsed);
  }
  onFrame(listener: FrameListener): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  emit(frame: WireFrame): void {
    for (const l of [...this.listeners]) l(frame);
  }
  framesWith(op: string): WireFrame[] {
    return this.sent.filter((f) => f.op === op);
  }
}

describe("DatasetStore watch/snapshot", () => {
  it("sends a watch frame and resolves with the snapshot", async () => {
    const t = new FakeTransport();
    const store = new DatasetStore(t);
    const p = store.request("events/live.jsonl", { tail: 200 });
    expect(t.sent).toHaveLength(1);
    expect(t.sent[0]).toMatchObject({
      action: "data",
      op: "watch",
      path: "events/live.jsonl",
      tail: 200,
    });
    const id = String(t.sent[0].id);
    t.emit({
      type: "data",
      id,
      op: "snapshot",
      path: "/home/u/.kervan/events/live.jsonl",
      body: [{ kind: "x" }],
    });
    await expect(p).resolves.toEqual({
      path: "/home/u/.kervan/events/live.jsonl",
      body: [{ kind: "x" }],
    });
    store.dispose();
  });

  it("rejects on an error frame with the gateway message", async () => {
    const t = new FakeTransport();
    const store = new DatasetStore(t);
    const p = store.request("events/live.jsonl");
    const id = String(t.sent[0].id);
    t.emit({
      type: "data",
      id,
      op: "error",
      message: "Path outside the data root",
    });
    await expect(p).rejects.toThrow("Path outside the data root");
    store.dispose();
  });

  it("retries while the transport is closed, then resolves", async () => {
    const t = new FakeTransport();
    t.failSends = 2;
    const store = new DatasetStore(t, { timeoutMs: 500, retryMs: 5 });
    const p = store.request("events/live.jsonl");
    // Two failed sends, then the retry interval delivered the watch
    // (it re-sends every retryMs until answered, like the vanilla bridge).
    await vi.waitFor(() => {
      expect(t.framesWith("watch").length).toBeGreaterThanOrEqual(1);
    });
    const id = String(t.framesWith("watch")[0].id);
    t.emit({
      type: "data",
      id,
      op: "snapshot",
      path: "events/live.jsonl",
      body: [],
    });
    await expect(p).resolves.toMatchObject({ body: [] });
    store.dispose();
  });

  it("times out when the transport never opens", async () => {
    const t = new FakeTransport();
    t.failSends = 1000;
    const store = new DatasetStore(t, { timeoutMs: 25, retryMs: 5 });
    await expect(store.request("events/live.jsonl")).rejects.toThrow(
      "data channel timeout",
    );
    store.dispose();
  });
});

describe("DatasetStore subscriptions + unwatch", () => {
  it("delivers snapshot then updates, and unwatch fires on last unsubscribe", async () => {
    const t = new FakeTransport();
    const store = new DatasetStore(t);
    const seen: unknown[] = [];
    const off = store.subscribe("events/live.jsonl", (body) => {
      seen.push(body);
    });
    expect(t.framesWith("watch")).toHaveLength(1);
    const id = String(t.framesWith("watch")[0].id);
    t.emit({
      type: "data",
      id,
      op: "snapshot",
      path: "/abs/events/live.jsonl",
      body: ["snap"],
    });
    t.emit({
      type: "data",
      id,
      op: "update",
      path: "/abs/events/live.jsonl",
      body: ["upd"],
    });
    expect(seen).toEqual([["snap"], ["upd"]]);
    off();
    const unwatches = t.framesWith("unwatch");
    expect(unwatches).toHaveLength(1);
    expect(unwatches[0]).toMatchObject({
      action: "data",
      op: "unwatch",
      path: "/abs/events/live.jsonl",
    });
    store.dispose();
  });

  it("refcounts subscribers: one watch, unwatch only after the last leaves", async () => {
    const t = new FakeTransport();
    const store = new DatasetStore(t);
    const off1 = store.subscribe("events/live.jsonl", () => undefined);
    const off2 = store.subscribe("events/live.jsonl", () => undefined);
    expect(t.framesWith("watch")).toHaveLength(1);
    off1();
    expect(t.framesWith("unwatch")).toHaveLength(0);
    off2();
    expect(t.framesWith("unwatch")).toHaveLength(1);
    store.dispose();
  });

  it("sends unwatch from Solid onCleanup when the owner disposes", async () => {
    const t = new FakeTransport();
    const store = new DatasetStore(t);
    let off: (() => void) | undefined;
    const dispose = createRoot((d) => {
      off = store.subscribe("events/live.jsonl", () => undefined);
      onCleanup(() => off?.());
      return d;
    });
    const id = String(t.framesWith("watch")[0].id);
    t.emit({
      type: "data",
      id,
      op: "snapshot",
      path: "/abs/events/live.jsonl",
      body: [],
    });
    expect(t.framesWith("unwatch")).toHaveLength(0);
    dispose();
    expect(t.framesWith("unwatch")).toHaveLength(1);
    expect(t.framesWith("unwatch")[0].path).toBe("/abs/events/live.jsonl");
    store.dispose();
  });
});

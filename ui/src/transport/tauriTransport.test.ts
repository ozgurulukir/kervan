import { describe, expect, it } from "vitest";
import {
  TauriTransport,
  toWireFrame,
  type TauriChannelLike,
  type TauriTransportOptions,
} from "./tauriTransport";
import type { WireFrame } from "./types";

class FakeChannel implements TauriChannelLike {
  onmessage: ((message: unknown) => void) | null = null;

  emit(message: unknown): void {
    this.onmessage?.(message);
  }
}

type InvokeCall = { command: string; args?: Record<string, unknown> };

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

function makeHarness(overrides: Partial<TauriTransportOptions> = {}) {
  const channel = new FakeChannel();
  const calls: InvokeCall[] = [];
  const timers: Array<{ callback: () => void; delayMs: number }> = [];
  let connectFailures = 0;
  let sendFailures = 0;
  const invoke = async (
    command: string,
    args?: Record<string, unknown>,
  ): Promise<unknown> => {
    calls.push({ command, args });
    if (command === "daemon_connect" && connectFailures > 0) {
      connectFailures -= 1;
      throw new Error("no daemon");
    }
    if (command === "daemon_send" && sendFailures > 0) {
      sendFailures -= 1;
      throw new Error("ipc write failed");
    }
    return {};
  };
  const transport = new TauriTransport({
    invoke,
    createChannel: () => channel,
    schedule: (callback, delayMs) => {
      timers.push({ callback, delayMs });
      return timers.length;
    },
    cancel: () => {},
    random: () => 0.5,
    ...overrides,
  });
  return {
    channel,
    calls,
    timers,
    transport,
    failNextConnects(count: number): void {
      connectFailures = count;
    },
    failNextSends(count: number): void {
      sendFailures = count;
    },
    fireTimer(): void {
      const timer = timers.shift();
      if (!timer) throw new Error("no reconnect timer scheduled");
      timer.callback();
    },
  };
}

describe("toWireFrame", () => {
  it("passes typed frames through and normalizes JSON-RPC shapes", () => {
    expect(toWireFrame({ type: "custom", value: 1 })).toEqual({
      type: "custom",
      value: 1,
    });
    expect(toWireFrame({ method: "turn/event", params: {} })).toEqual({
      method: "turn/event",
      params: {},
      type: "turn/event",
    });
    expect(toWireFrame({ id: 3, result: { ok: true } })).toEqual({
      id: 3,
      result: { ok: true },
      type: "daemon-response",
    });
    expect(toWireFrame('{"method":"ping"}')).toEqual({
      method: "ping",
      type: "ping",
    });
    expect(toWireFrame("not json")).toBeNull();
    expect(toWireFrame(42)).toBeNull();
    expect(toWireFrame([1, 2])).toBeNull();
  });
});

describe("TauriTransport", () => {
  it("passes connectionId to every bridge command when configured", async () => {
    const harness = makeHarness({ connectionId: "chat:/work" });
    harness.transport.connect();
    await flush();
    expect(harness.calls).toEqual([
      {
        command: "daemon_connect",
        args: { onFrame: harness.channel, connectionId: "chat:/work" },
      },
    ]);

    harness.transport.send({ type: "ping", id: 1 });
    await flush();
    expect(harness.calls.at(-1)).toEqual({
      command: "daemon_send",
      args: {
        frame: { type: "ping", method: "ping", id: 1 },
        connectionId: "chat:/work",
      },
    });

    harness.transport.close();
    await flush();
    expect(harness.calls.at(-1)).toEqual({
      command: "daemon_close",
      args: { connectionId: "chat:/work" },
    });
  });

  it("connects, forwards frames both ways, and normalizes inbound frames", async () => {
    const harness = makeHarness();
    const received: WireFrame[] = [];
    harness.transport.onFrame((frame) => received.push(frame));

    harness.transport.connect();
    await flush();
    expect(harness.transport.state).toBe("open");
    expect(harness.calls).toEqual([
      { command: "daemon_connect", args: { onFrame: harness.channel } },
    ]);

    harness.transport.send({ type: "ping", id: 1, params: {} });
    await flush();
    expect(harness.calls.at(-1)).toEqual({
      command: "daemon_send",
      args: { frame: { type: "ping", method: "ping", id: 1, params: {} } },
    });

    harness.channel.emit({ id: 1, result: { pong: true } });
    harness.channel.emit({ method: "turn/event", params: { kind: "done" } });
    harness.channel.emit({ type: "custom", value: 2 });
    harness.channel.emit("garbage");
    expect(received).toEqual([
      { id: 1, result: { pong: true }, type: "daemon-response" },
      { method: "turn/event", params: { kind: "done" }, type: "turn/event" },
      { type: "custom", value: 2 },
    ]);
  });

  it("throws when sending before open or with invalid JSON text", async () => {
    const harness = makeHarness();
    expect(() => harness.transport.send({ type: "ping" })).toThrow("not open");
    harness.transport.connect();
    await flush();
    expect(() => harness.transport.send("not json")).toThrow("valid JSON");
  });

  it("schedules a reconnect after a failed connect and opens on retry", async () => {
    const closes: unknown[] = [];
    const harness = makeHarness({ onClose: (info) => closes.push(info) });
    harness.failNextConnects(1);

    harness.transport.connect();
    await flush();
    expect(harness.transport.state).toBe("reconnecting");
    expect(closes).toHaveLength(1);

    harness.fireTimer();
    await flush();
    expect(harness.transport.state).toBe("open");
  });

  it("gives up to exhausted once the reconnect budget is spent", async () => {
    const harness = makeHarness();
    harness.failNextConnects(50);

    harness.transport.connect();
    await flush();
    for (let i = 0; i < 12 && harness.transport.state !== "exhausted"; i += 1) {
      harness.fireTimer();
      await flush();
    }
    expect(harness.transport.state).toBe("exhausted");

    harness.failNextConnects(0);
    harness.transport.retry();
    await flush();
    expect(harness.transport.state).toBe("open");
  });

  it("reconnects when a send fails against a dropped bridge", async () => {
    const harness = makeHarness();
    harness.transport.connect();
    await flush();
    expect(harness.transport.state).toBe("open");

    harness.failNextSends(2);
    harness.transport.send({ type: "ping", id: 9 });
    harness.transport.send({ type: "ping", id: 10 });
    await flush();
    expect(harness.transport.state).toBe("reconnecting");
    expect(harness.timers).toHaveLength(1);

    harness.fireTimer();
    await flush();
    expect(harness.transport.state).toBe("open");
  });

  it("close() closes the bridge and ignores late channel frames", async () => {
    const harness = makeHarness();
    const received: WireFrame[] = [];
    harness.transport.onFrame((frame) => received.push(frame));
    harness.transport.connect();
    await flush();

    harness.transport.close();
    await flush();
    expect(harness.transport.state).toBe("closed");
    expect(harness.calls.at(-1)?.command).toBe("daemon_close");

    harness.channel.emit({ method: "turn/event", params: {} });
    expect(received).toEqual([]);
    expect(() => harness.transport.send({ type: "ping" })).toThrow("not open");
  });
});

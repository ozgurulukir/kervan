import { describe, expect, it } from "vitest";
import {
  CLOSE_QUIT,
  CLOSE_WORKSPACE_NOT_ALLOWED,
  QUIT_REASON,
  WORKSPACE_OUTSIDE_ROOTS_REASON,
} from "./closeCodes";
import { WebSocketTransport } from "./WebSocketTransport";
import type { WebSocketLike } from "./socket";
import type { TransportCloseInfo, TransportState, WireFrame } from "./types";

class FakeSocket implements WebSocketLike {
  readyState = 0;
  readonly sent: string[] = [];
  readonly closeCalls: Array<{ code?: number; reason?: string }> = [];
  onopen: ((event: unknown) => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((event: { code?: number; reason?: string }) => void) | null = null;
  onerror: ((event: unknown) => void) | null = null;

  constructor(readonly url: string) {}

  send(data: string): void {
    this.sent.push(data);
  }

  close(code?: number, reason?: string): void {
    this.closeCalls.push({ code, reason });
    this.readyState = 3;
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.({});
  }

  message(data: unknown): void {
    this.onmessage?.({ data });
  }

  drop(code?: number, reason?: string): void {
    this.readyState = 3;
    this.onclose?.({ code, reason });
  }
}

type FakeTimer = {
  handle: number;
  delayMs: number;
  fn: () => void;
  cancelled: boolean;
  fired: boolean;
};

function fakeScheduler() {
  const timers: FakeTimer[] = [];
  let nextHandle = 1;
  return {
    schedule(fn: () => void, delayMs: number): number {
      const handle = nextHandle++;
      timers.push({ handle, delayMs, fn, cancelled: false, fired: false });
      return handle;
    },
    cancel(handle: unknown): void {
      const timer = timers.find((item) => item.handle === handle);
      if (timer) timer.cancelled = true;
    },
    pending() {
      return timers.filter((item) => !item.cancelled && !item.fired);
    },
    runNext(): FakeTimer {
      const timer = timers.find((item) => !item.cancelled && !item.fired);
      if (!timer) throw new Error("no pending reconnect timer");
      timer.fired = true;
      timer.fn();
      return timer;
    },
  };
}

function setup() {
  const sockets: FakeSocket[] = [];
  const scheduler = fakeScheduler();
  const states: TransportState[] = [];
  const closes: TransportCloseInfo[] = [];
  const transport = new WebSocketTransport({
    url: () => `ws://127.0.0.1:8080/ws?tab=${sockets.length}`,
    createSocket: (url) => {
      const socket = new FakeSocket(url);
      sockets.push(socket);
      return socket;
    },
    schedule: scheduler.schedule,
    cancel: scheduler.cancel,
    random: () => 0.5,
    onClose: (info) => closes.push(info),
  });
  transport.onStateChange((state) => states.push(state));
  return { transport, sockets, scheduler, states, closes };
}

describe("WebSocketTransport", () => {
  it("connects to kervan-web and delivers parsed frames to subscribers", () => {
    const { transport, sockets, states } = setup();
    const received: WireFrame[] = [];
    const unsubscribe = transport.onFrame((frame) => received.push(frame));

    transport.connect();
    expect(transport.state).toBe("connecting");
    expect(sockets).toHaveLength(1);
    expect(sockets[0]?.url).toMatch(/\/ws\?/);
    sockets[0]?.open();
    expect(transport.state).toBe("open");

    sockets[0]?.message(JSON.stringify({ type: "init", cwd: "/work" }));
    sockets[0]?.message("not json");
    sockets[0]?.message(JSON.stringify({ type: 42 }));
    sockets[0]?.message(JSON.stringify({ noType: true }));
    expect(received).toEqual([{ type: "init", cwd: "/work" }]);

    unsubscribe();
    sockets[0]?.message(JSON.stringify({ type: "stream", data: {} }));
    expect(received).toHaveLength(1);
    expect(states).toEqual(["connecting", "open"]);
  });

  it("serializes objects on send and fails fast before open", () => {
    const { transport, sockets } = setup();
    expect(() => transport.send({ type: "rpc" })).toThrow(/not open/);
    transport.connect();
    expect(() => transport.send({ type: "rpc" })).toThrow(/not open/);
    sockets[0]?.open();
    transport.send({ type: "rpc", action: "rpc" });
    transport.send("raw-text");
    expect(sockets[0]?.sent).toEqual([
      JSON.stringify({ type: "rpc", action: "rpc" }),
      "raw-text",
    ]);
  });

  it("reconnects after a transient close and resets attempts on open", () => {
    const { transport, sockets, scheduler, states } = setup();
    transport.connect();
    sockets[0]?.open();
    sockets[0]?.drop(1006, "abnormal");

    expect(transport.state).toBe("reconnecting");
    expect(scheduler.pending()).toHaveLength(1);
    const firstDelay = scheduler.runNext();
    expect(firstDelay.delayMs).toBe(1500);
    expect(sockets).toHaveLength(2);
    sockets[1]?.open();
    expect(transport.state).toBe("open");

    sockets[1]?.drop(1012, "gateway restarting");
    expect(scheduler.runNext().delayMs).toBe(1500);
    expect(states.at(-1)).toBe("reconnecting");
  });

  it("exhausts the retry budget after eight consecutive failures", () => {
    const { transport, sockets, scheduler } = setup();
    transport.connect();
    for (let attempt = 1; attempt <= 8; attempt += 1) {
      sockets.at(-1)?.drop(1006);
      expect(transport.state).toBe("reconnecting");
      expect(scheduler.pending()).toHaveLength(1);
      scheduler.runNext();
    }
    sockets.at(-1)?.drop(1006);
    expect(transport.state).toBe("exhausted");
    expect(scheduler.pending()).toHaveLength(0);
  });

  it("parks on /quit (CLOSE_QUIT + Quit requested) and only reconnects on retry", () => {
    const { transport, sockets, scheduler, closes } = setup();
    transport.connect();
    sockets[0]?.open();
    sockets[0]?.drop(CLOSE_QUIT, QUIT_REASON);

    expect(transport.state).toBe("parked");
    expect(transport.terminalClose?.code).toBe(CLOSE_QUIT);
    expect(transport.terminalClose?.label).toBe("Tab quit");
    expect(transport.terminalClose?.hint).toMatch(/Retry/);
    expect(closes.at(-1)?.terminal).toBe(true);
    expect(scheduler.pending()).toHaveLength(0);
    expect(sockets).toHaveLength(1);

    transport.retry();
    expect(transport.state).toBe("connecting");
    expect(sockets).toHaveLength(2);
    sockets[1]?.open();
    expect(transport.state).toBe("open");
  });

  it("retries a bare 1000 but parks on terminal refusal codes", () => {
    const transient = setup();
    transient.transport.connect();
    transient.sockets[0]?.open();
    transient.sockets[0]?.drop(1000, "normal closure");
    expect(transient.transport.state).toBe("reconnecting");
    expect(transient.scheduler.pending()).toHaveLength(1);

    const refused = setup();
    refused.transport.connect();
    refused.sockets[0]?.open();
    refused.sockets[0]?.drop(
      CLOSE_WORKSPACE_NOT_ALLOWED,
      WORKSPACE_OUTSIDE_ROOTS_REASON,
    );
    expect(refused.transport.state).toBe("parked");
    expect(refused.transport.terminalClose?.label).toBe(
      "Workspace outside allowed roots",
    );
    expect(refused.transport.terminalClose?.hint).toMatch(
      /KERVAN_WEB_ALLOWED_ROOTS/,
    );
    expect(refused.scheduler.pending()).toHaveLength(0);
  });

  it("manual close cancels pending reconnects and stops the loop", () => {
    const { transport, sockets, scheduler } = setup();
    transport.connect();
    sockets[0]?.open();
    sockets[0]?.drop(1006);
    expect(scheduler.pending()).toHaveLength(1);
    transport.close();
    expect(transport.state).toBe("closed");
    expect(scheduler.pending()).toHaveLength(0);
    expect(sockets).toHaveLength(1);
  });

  it("schedules a retry when socket construction throws", () => {
    const scheduler = fakeScheduler();
    let attempts = 0;
    const created: FakeSocket[] = [];
    const transport = new WebSocketTransport({
      url: "ws://127.0.0.1:8080/ws",
      createSocket: (url) => {
        attempts += 1;
        if (attempts === 1) throw new Error("boom");
        const socket = new FakeSocket(url);
        created.push(socket);
        return socket;
      },
      schedule: scheduler.schedule,
      cancel: scheduler.cancel,
      random: () => 0.5,
    });
    transport.connect();
    expect(transport.state).toBe("reconnecting");
    scheduler.runNext();
    expect(created).toHaveLength(1);
    created[0]?.open();
    expect(transport.state).toBe("open");
  });
});

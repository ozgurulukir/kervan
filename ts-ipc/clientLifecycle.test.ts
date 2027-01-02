import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { describe, test } from "node:test";
import { IpcClient, type IpcClientOptions } from "./client.js";
import type { IpcSocketLike, IpcClientTimers } from "./clientConnect.js";
import type { NotificationDispatch } from "./clientNotifications.js";
import { toConnectPath } from "./platform.js";

/** A socket whose connect, close and frames are entirely test-driven. */
class FakeSocket extends EventEmitter implements IpcSocketLike {
  destroyed = false;
  ended = false;
  path = "";
  readonly writes: (string | Buffer)[] = [];
  private connectListener: (() => void) | null = null;

  connect(path: string, listener?: () => void): this {
    this.path = path;
    this.connectListener = listener ?? null;
    return this;
  }

  write(data: string | Buffer): boolean {
    this.writes.push(data);
    return true;
  }

  end(callback?: () => void): this {
    this.ended = true;
    callback?.();
    return this;
  }

  destroy(error?: Error): this {
    this.destroyed = true;
    if (error) this.emit("error", error);
    this.emit("close");
    return this;
  }

  complete(): void {
    this.connectListener?.();
  }

  fail(error: Error): void {
    this.emit("error", error);
    this.emit("close");
  }

  receive(message: unknown): void {
    this.emit("data", Buffer.from(JSON.stringify(message) + "\n"));
  }
}

/** Timers fire only when advance() crosses their deadline. */
class FakeTimers implements IpcClientTimers {
  private nextId = 1;
  private readonly tasks = new Map<
    number,
    { at: number; callback: () => void }
  >();
  private now = 0;

  setTimeout(callback: () => void, ms: number): number {
    const id = this.nextId++;
    this.tasks.set(id, { at: this.now + ms, callback });
    return id;
  }

  clearTimeout(handle: unknown): void {
    this.tasks.delete(handle as number);
  }

  advance(ms: number): void {
    this.now += ms;
    for (const [id, task] of [...this.tasks]) {
      if (task.at <= this.now) {
        this.tasks.delete(id);
        task.callback();
      }
    }
  }

  get count(): number {
    return this.tasks.size;
  }
}

function harness(overrides: Partial<IpcClientOptions> = {}) {
  const sockets: FakeSocket[] = [];
  const timers = new FakeTimers();
  const client = new IpcClient({
    requestTimeoutMs: 0,
    connectTimeoutMs: 100,
    timers,
    socketFactory: () => {
      const socket = new FakeSocket();
      sockets.push(socket);
      return socket;
    },
    ...overrides,
  });
  return { client, sockets, timers };
}

/** A bounded wait only: catches a hang without a suite-wide real sleep. */
async function bounded<T>(promise: Promise<T>, label: string): Promise<T> {
  let handle: ReturnType<typeof setTimeout> | undefined;
  const watchdog = new Promise<never>((_, reject) => {
    handle = setTimeout(
      () => reject(new Error(`${label} did not settle`)),
      100,
    );
  });
  try {
    return await Promise.race([promise, watchdog]);
  } finally {
    if (handle) clearTimeout(handle);
  }
}

function queueCount(client: IpcClient): number {
  const dispatch = (
    client as unknown as { notifications: NotificationDispatch }
  ).notifications;
  return dispatch.pendingCount;
}

describe("IpcClient connection lifecycle (#1191)", () => {
  test("overlapping connects both settle; the superseded socket is destroyed", async () => {
    const { client, sockets, timers } = harness();
    const first = client.connect("a.sock");
    const second = client.connect("b.sock");

    await assert.rejects(
      bounded(first, "first connect"),
      /Connection replaced/,
    );
    assert.equal(sockets.length, 2, "a second dial must create its own socket");
    assert.equal(
      sockets[0].destroyed,
      true,
      "in-flight socket was not tracked",
    );
    assert.equal(sockets[0].path, toConnectPath("a.sock"));

    sockets[1].complete();
    await bounded(second, "second connect");
    assert.equal(client.connected, true);
    assert.equal(timers.count, 0, "connect timers must not outlive a settle");

    // A late callback from the stale socket cannot settle the live client.
    sockets[0].complete();
    assert.equal(client.connected, true);
    await client.disconnect();
  });

  test("connect timeout rejects, destroys the socket, fires handlers once", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
    });
    const pending = client.connect("slow.sock");
    const rejection = assert.rejects(
      bounded(pending, "timed-out connect"),
      /connect timed out after 100ms/,
    );
    timersAdvance(client, 100);
    await rejection;
    assert.equal(sockets[0].destroyed, true);
    assert.equal(disconnects, 1);
    sockets[0].emit("close");
    assert.equal(disconnects, 1, "late close must not fire handlers twice");
  });

  test("fast-fail error fires handlers once and unsubscribe stops a handler", async () => {
    const { client, sockets } = harness();
    let kept = 0;
    let removed = 0;
    const off = client.onDisconnect(() => {
      removed++;
    });
    client.onDisconnect(() => {
      kept++;
    });
    off();

    const pending = client.connect("dead.sock");
    const rejection = assert.rejects(
      bounded(pending, "failed connect"),
      /boom/,
    );
    sockets[0].fail(new Error("boom"));
    await rejection;
    assert.equal(kept, 1, "fast-fail skipped disconnect handlers");
    assert.equal(removed, 0, "unsubscribe must remove the handler");
    sockets[0].emit("close");
    assert.equal(kept, 1, "close after failure must not re-fire handlers");
  });

  test("disconnect() rejects an in-flight connect and settles it exactly once", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
    });
    const pending = client.connect("a.sock");
    const rejection = assert.rejects(
      bounded(pending, "disconnected connect"),
      /Client disconnected/,
    );
    await client.disconnect();
    await rejection;
    assert.equal(sockets[0].destroyed, true);
    assert.equal(disconnects, 1);
    sockets[0].complete();
    assert.equal(disconnects, 1);
  });

  test("disconnect() after a remote close does not re-fire handlers (#1503)", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
    });
    const connecting = client.connect("a.sock");
    sockets[0].complete();
    await connecting;
    assert.equal(client.connected, true);

    // Server destroys the socket: close fires handlers once.
    sockets[0].fail(new Error("Connection closed"));
    assert.equal(client.connected, false);
    assert.equal(disconnects, 1, "remote close must fire handlers once");

    await client.disconnect();
    assert.equal(
      disconnects,
      1,
      "disconnect() after a remote close must not re-fire handlers",
    );
    await client.disconnect();
    assert.equal(disconnects, 1);
  });

  test("disconnect() after a failed connect does not re-fire handlers (#1503)", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
    });
    const pending = client.connect("dead.sock");
    const rejection = assert.rejects(
      bounded(pending, "failed connect"),
      /boom/,
    );
    sockets[0].fail(new Error("boom"));
    await rejection;
    assert.equal(disconnects, 1);

    await client.disconnect();
    assert.equal(
      disconnects,
      1,
      "disconnect() after a failed connect must not re-fire handlers",
    );
  });

  test("handlers fire again on a fresh connection after disconnect (#1503)", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
    });
    const first = client.connect("a.sock");
    sockets[0].complete();
    await first;
    sockets[0].fail(new Error("Connection closed"));
    assert.equal(disconnects, 1);
    await client.disconnect();
    assert.equal(disconnects, 1);

    const second = client.connect("a.sock");
    sockets[1].complete();
    await second;
    sockets[1].fail(new Error("Connection closed"));
    assert.equal(
      disconnects,
      2,
      "a reconnect must re-arm handlers for the new connection",
    );
    await client.disconnect();
    assert.equal(disconnects, 2);
  });

  test("disconnect() during an in-flight connect fires exactly once (#1503)", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
    });
    const pending = client.connect("a.sock");
    const settled = pending.catch((error: Error) => error);
    await client.disconnect();
    await bounded(settled, "in-flight connect");
    assert.equal(sockets[0].destroyed, true);
    assert.equal(
      disconnects,
      1,
      "the destroyed in-flight socket's close must not re-fire handlers",
    );
    await client.disconnect();
    assert.equal(disconnects, 1);
  });

  test("reentrant disconnect() inside a handler does not re-fire (#1503)", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
      // Fire-and-forget: the handler cannot await its own disconnect.
      void client.disconnect();
    });
    const connecting = client.connect("a.sock");
    sockets[0].complete();
    await connecting;
    sockets[0].fail(new Error("Connection closed"));
    assert.equal(disconnects, 1);
    await client.disconnect();
    assert.equal(disconnects, 1);
  });

  test("disconnect() after an oversized frame does not re-fire (#1503)", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
    });
    const connecting = client.connect("a.sock");
    sockets[0].complete();
    await connecting;
    // One newline-free chunk larger than the 64 MiB frame cap.
    sockets[0].emit("data", Buffer.alloc(64 * 1024 * 1024 + 1, 0x61));
    assert.equal(disconnects, 1, "oversized frame must fire handlers once");
    await client.disconnect();
    assert.equal(disconnects, 1);
  });

  test("two explicit disconnects fire handlers once (#1191 review)", async () => {
    const { client, sockets } = harness();
    let disconnects = 0;
    client.onDisconnect(() => {
      disconnects++;
    });
    const connecting = client.connect("a.sock");
    sockets[0].complete();
    await connecting;

    await client.disconnect();
    await client.disconnect();
    assert.equal(
      disconnects,
      1,
      "a second disconnect must not re-fire handlers",
    );
  });

  test("notification tails delete their map entry once settled", async () => {
    const { client, sockets } = harness();
    const connecting = client.connect("a.sock");
    sockets[0].complete();
    await connecting;
    assert.equal(queueCount(client), 0);

    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let handled = 0;
    client.onNotification("stream/event", async () => {
      handled++;
      await gate;
    });
    for (let i = 0; i < 40; i++) {
      sockets[0].receive({ method: "stream/event", params: { seq: i } });
    }
    await Promise.resolve();
    assert.equal(queueCount(client), 1, "a stalled chain must retain one tail");
    release();
    await client.flushNotifications("stream/event");
    assert.equal(handled, 40);
    assert.equal(queueCount(client), 0, "settled tail leaked its closure");
    await client.disconnect();
  });
});

// Kept local to the harness: the fake timer is advanced explicitly, never slept.
function timersAdvance(client: IpcClient, ms: number): void {
  (client as unknown as { timers: FakeTimers }).timers.advance(ms);
}

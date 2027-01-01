import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  MAX_TIMEOUT_MS,
  TurnBusyError,
  TurnSession,
  type TurnSessionOptions,
  type TurnSessionTimers,
} from "./turnSession.js";

/** Deterministic clock: timers fire only when advance() crosses their due time. */
class FakeClock implements TurnSessionTimers {
  private now = 0;
  private nextId = 1;
  private tasks = new Map<
    { unref?(): void },
    { id: number; at: number; fn: () => void }
  >();

  setTimeout(fn: () => void, ms: number): { unref?(): void } {
    // The handle IS the map key: clearTimeout receives exactly this object,
    // so cancellation must go through it (deleting by a numeric id here would
    // silently never cancel anything).
    const handle = { unref: () => {} };
    this.tasks.set(handle, { id: this.nextId++, at: this.now + ms, fn });
    return handle;
  }

  clearTimeout(handle: unknown): void {
    this.tasks.delete(handle as { unref?(): void });
  }

  /** Pending timer count — lets tests assert nothing leaks on dispose. */
  get size(): number {
    return this.tasks.size;
  }

  advance(ms: number): void {
    this.now += ms;
    for (;;) {
      const due = [...this.tasks.entries()]
        .filter(([, task]) => task.at <= this.now)
        .sort((a, b) => a[1].at - b[1].at || a[1].id - b[1].id);
      if (due.length === 0) return;
      const [handle, task] = due[0];
      this.tasks.delete(handle);
      task.fn();
    }
  }
}

interface Gate {
  resolve(): void;
  reject(err: Error): void;
}

function harness(overrides: Partial<TurnSessionOptions<string>> = {}) {
  const clock = new FakeClock();
  const gates: Gate[] = [];
  const submits: string[] = [];
  const session = new TurnSession<string>({
    ownClientId: 1,
    timers: clock,
    submit: (text: string) => {
      submits.push(text);
      return new Promise<void>((resolve, reject) => {
        gates.push({ resolve, reject });
      });
    },
    ...overrides,
  });
  return { clock, gates, submits, session };
}

/** Let pending promise continuations (await submit / await done) run. */
const tick = () => new Promise<void>((resolve) => setImmediate(resolve));

const terminal = (clientId = 1) => ({ type: "result", client_id: clientId });
const chunk = (content: string, clientId = 1) => ({
  type: "assistant_chunk",
  content,
  client_id: clientId,
});

describe("TurnSession concurrency protocol", () => {
  test("(a) one active turn; queued messages are released in order", async () => {
    const { gates, submits, session } = harness();

    assert.equal(session.submit("a", "m1"), true);
    assert.equal(session.activeKey, "a");
    assert.equal(session.submit("a", "m2"), true);
    assert.equal(session.submit("a", "m3"), true);
    assert.equal(session.queueLength("a"), 2);
    assert.deepEqual(submits, ["m1"]);

    for (const expected of ["m1", "m2", "m3"]) {
      session.handleStreamEvent(chunk(expected));
      session.handleStreamEvent(terminal());
      gates.shift()!.resolve();
      await tick();
      assert.equal(session.activeKey, expected === "m3" ? null : "a");
    }
    assert.deepEqual(submits, ["m1", "m2", "m3"]);
    assert.equal(session.queueLength("a"), 0);
    assert.equal(session.isProcessing, false);
  });

  test("(b) per-key queue cap refuses over-cap messages", async () => {
    const { gates, session } = harness({ maxQueueLength: 2 });

    assert.equal(session.submit("a", "m1"), true);
    assert.equal(session.submit("a", "m2"), true);
    assert.equal(session.submit("a", "m3"), true);
    assert.equal(session.submit("a", "m4"), false);
    assert.equal(session.queueLength("a"), 2);

    // Drain cleanly so no turn rejects in the background.
    for (let i = 0; i < 3; i++) {
      session.handleStreamEvent(terminal());
      gates[i].resolve();
      await tick();
    }
    assert.equal(session.isProcessing, false);
  });

  test("(c) waiting-set retry fires after client_id_changed with backoff", async () => {
    const parked: string[] = [];
    const { clock, gates, submits, session } = harness({
      retryBaseMs: 100,
      retryMaxMs: 1_000,
      onBusy: (key) => parked.push(key),
    });

    session.submit("a", "a1"); // owns the slot
    session.submit("b", "b1"); // parked behind a
    assert.deepEqual(parked, ["b"]);
    assert.equal(session.activeKey, "a");

    session.setClientId(2); // schedules a retry after retryDelayMs(1) = 100ms
    clock.advance(50);
    assert.deepEqual(parked, ["b"]);
    clock.advance(50);
    assert.deepEqual(parked, ["b", "b"]); // retry attempted; a still holds slot

    // Release a under the new client id; b must then take the slot.
    session.handleStreamEvent(terminal(2));
    gates[0].resolve();
    await tick();
    assert.equal(session.activeKey, "b");
    assert.deepEqual(submits, ["a1", "b1"]);

    session.handleStreamEvent(terminal(2));
    gates[1].resolve();
    await tick();
    assert.equal(session.isProcessing, false);
  });

  test("(d) a lost terminal event lets the watchdog release the slot", async () => {
    let watchdogCalls = 0;
    const { clock, session } = harness({
      watchdogMs: 1_000,
      onWatchdog: () => {
        watchdogCalls++;
      },
    });

    // The submit RPC never responds and no terminal event arrives.
    const turn = session.run("a", "m1");
    await tick();
    assert.equal(session.activeKey, "a");
    assert.equal(session.hasWatchdog, true);

    clock.advance(999);
    assert.equal(session.isProcessing, true);
    clock.advance(1);

    await assert.rejects(turn, /timed out waiting for the daemon response/);
    assert.equal(watchdogCalls, 1);
    assert.equal(session.activeKey, null);
    assert.equal(session.isProcessing, false);
    assert.equal(session.hasWatchdog, false);
  });

  test("(e) a rejected submit RPC releases the slot via the backstop", async () => {
    const { gates, session } = harness();

    const first = session.run("a", "m1");
    gates[0].reject(new Error("rpc unavailable"));
    await assert.rejects(first, /rpc unavailable/);
    assert.equal(session.activeKey, null);
    assert.equal(session.isProcessing, false);
    assert.equal(session.hasWatchdog, false);

    // The next turn is not rejected as busy.
    const second = session.run("a", "m2");
    assert.equal(session.activeKey, "a");
    session.handleStreamEvent(terminal());
    gates[1].resolve();
    assert.equal((await second).text, "");
  });

  test("(f) correlation ignores foreign-id and no-pending stream events", async () => {
    const { gates, session } = harness();

    const first = session.run("a", "m1");
    session.handleStreamEvent(chunk("FOREIGN", 2)); // other client
    session.handleStreamEvent({ type: "result", client_id: 2 });
    session.handleStreamEvent(chunk("OWN"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    assert.equal((await first).text, "OWN");

    // No pending turn: a late terminal event is a harmless no-op.
    session.handleStreamEvent(terminal());
    assert.equal(session.isProcessing, false);

    // A second turn must not inherit the first turn's accumulator.
    const second = session.run("b", "m2");
    session.handleStreamEvent(chunk("SECOND"));
    session.handleStreamEvent(terminal());
    gates[1].resolve();
    assert.equal((await second).text, "SECOND");
  });

  test("run() fails fast while another key holds the slot", async () => {
    const { gates, session } = harness();
    const first = session.run("a", "m1");
    await assert.rejects(session.run("b", "m2"), TurnBusyError);
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await first;
  });

  test("RPC response backstop settles a turn whose terminal event was lost", async () => {
    const { gates, session } = harness();
    const turn = session.run("a", "m1");
    // No terminal event; the RPC response is the authoritative backstop.
    gates[0].resolve();
    await assert.rejects(turn, (err: Error & { turnReason?: string }) => {
      assert.equal(err.turnReason, "backstop");
      assert.match(err.message, /timed out waiting for the daemon response/);
      return true;
    });
    assert.equal(session.isProcessing, false);
  });

  test("a queued turn failure surfaces through onTurnError", async () => {
    const failures: string[] = [];
    const { gates, session } = harness({
      onTurnError: (key, err) => failures.push(`${key}:${err.message}`),
    });

    assert.equal(session.submit("a", "m1"), true);
    assert.equal(session.submit("a", "m2"), true);
    gates[0].reject(new Error("rpc unavailable"));
    await tick();

    // The failure is routed to the hook — not lost to an unhandled rejection.
    assert.deepEqual(failures, ["a:rpc unavailable"]);
    // The queue keeps draining after the failed turn.
    assert.equal(session.activeKey, "a");
    session.handleStreamEvent(terminal());
    gates[1].resolve();
    await tick();
    assert.equal(session.isProcessing, false);
    assert.equal(session.queueLength("a"), 0);
  });

  test("dispose settles the in-flight turn and clears every timer", async () => {
    const { clock, session } = harness({ watchdogMs: 1_000, retryBaseMs: 100 });

    const turn = session.run("a", "m1");
    session.submit("b", "b1"); // parked behind a
    session.setClientId(2); // schedules the waiting-set retry timer
    assert.ok(clock.size >= 2); // watchdog + retry timer

    session.dispose();
    assert.equal(clock.size, 0);
    assert.equal(session.isProcessing, false);

    await assert.rejects(turn, (err: Error & { turnReason?: string }) => {
      assert.equal(err.turnReason, "disposed");
      assert.match(err.message, /disposed/);
      return true;
    });
  });

  test("a message submitted during run() queues behind it instead of racing the slot", async () => {
    const { gates, submits, session } = harness();

    const turn = session.run("a", "m1");
    assert.equal(session.submit("a", "m2"), true);
    assert.equal(session.queueLength("a"), 1);

    session.handleStreamEvent(terminal());
    gates[0].resolve();
    assert.equal((await turn).text, "");
    await tick();

    // The queued message now takes its turn through the normal drain.
    assert.deepEqual(submits, ["m1", "m2"]);
    session.handleStreamEvent(terminal());
    gates[1].resolve();
    await tick();
    assert.equal(session.isProcessing, false);
    assert.equal(session.queueLength("a"), 0);
  });

  test("a drained queue key is released instead of retained", async () => {
    const { gates, session } = harness();

    assert.equal(session.submit("a", "m1"), true);
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();

    assert.equal(session.isProcessing, false);
    assert.equal(session.queueLength("a"), 0);
    const queues = (session as unknown as { queues: Map<string, string[]> })
      .queues;
    assert.equal(queues.has("a"), false);

    // The released key stays fully reusable.
    assert.equal(session.submit("a", "m2"), true);
    session.handleStreamEvent(terminal());
    gates[1].resolve();
    await tick();
    assert.equal(session.isProcessing, false);
    assert.equal(queues.has("a"), false);
  });

  test("a throwing onEvent hook cannot corrupt accumulation or the settle", async () => {
    let hookCalls = 0;
    const { gates, session } = harness({
      onEvent: () => {
        hookCalls++;
        throw new Error("hook boom");
      },
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(chunk("hello"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();

    assert.equal((await turn).text, "hello");
    assert.equal(hookCalls, 2);
  });

  test("backstop awaits flushNotifications so a queued terminal event settles normally (#752)", async () => {
    let resolveFlush!: () => void;
    const flushPromise = new Promise<void>((resolve) => {
      resolveFlush = resolve;
    });
    const { gates, session } = harness({
      flushNotifications: () => flushPromise,
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(chunk("answer"));
    // RPC response arrives before the queued async stream/event handler runs.
    gates[0].resolve();
    await tick();

    // The queued terminal notification runs during flushNotifications.
    session.handleStreamEvent(terminal());
    resolveFlush();

    const result = await turn;
    assert.equal(result.reason, "terminal");
    assert.equal(result.text, "answer");
  });

  test("spaced events keep a turn alive past the deadline", async () => {
    let watchdogCalls = 0;
    const { clock, session } = harness({
      watchdogMs: 10 * 60 * 1000,
      onWatchdog: () => {
        watchdogCalls++;
      },
    });

    const turn = session.run("a", "m1");
    void turn.catch(() => {}); // avoid an unhandled rejection if it settles early
    await tick();
    assert.equal(session.hasWatchdog, true);

    for (let i = 0; i < 4; i++) {
      clock.advance(9 * 60 * 1000);
      session.handleStreamEvent(chunk(`c${i}`));
      await tick();
      assert.equal(session.isProcessing, true);
    }

    // No further event: the idle deadline finally releases the turn.
    clock.advance(10 * 60 * 1000);
    await assert.rejects(turn, /timed out waiting for the daemon response/);
    assert.equal(watchdogCalls, 1);
    assert.equal(session.isProcessing, false);
    assert.equal(clock.size, 0);
  });

  test("a busy daemon keeps a turn alive with no events", async () => {
    let busy = true;
    let watchdogCalls = 0;
    const { clock, session } = harness({
      watchdogMs: 1_000,
      isTurnBusy: async () => busy,
      onWatchdog: () => {
        watchdogCalls++;
      },
    });

    const turn = session.run("a", "m1");
    void turn.catch(() => {});
    await tick();

    // First idle deadline: the probe says busy, so the turn is re-armed.
    clock.advance(1_000);
    await tick();
    assert.equal(session.isProcessing, true);
    assert.equal(watchdogCalls, 0);

    // Daemon goes idle: the next deadline settles the turn.
    busy = false;
    clock.advance(1_000);
    await tick();
    await assert.rejects(turn, /timed out waiting for the daemon response/);
    assert.equal(watchdogCalls, 1);
    assert.equal(session.isProcessing, false);
    assert.equal(clock.size, 0);
  });

  test("a probe timeout counts as not busy", async () => {
    let watchdogCalls = 0;
    const { clock, session } = harness({
      watchdogMs: 1_000,
      probeTimeoutMs: 500,
      isTurnBusy: () => new Promise<boolean>(() => {}),
      onWatchdog: () => {
        watchdogCalls++;
      },
    });

    const turn = session.run("a", "m1");
    void turn.catch(() => {});
    await tick();

    clock.advance(1_000); // watchdog fires; the probe is in flight
    await tick();
    assert.equal(session.isProcessing, true);

    clock.advance(500); // the runner's authoritative bound expires
    await tick();
    await assert.rejects(turn, /timed out waiting for the daemon response/);
    assert.equal(watchdogCalls, 1);
    assert.equal(session.isProcessing, false);
    assert.equal(clock.size, 0);
  });

  test("non-finite probeTimeoutMs falls back to the 5000 default (#1051)", async () => {
    for (const probeTimeoutMs of [Number.NaN, Number.POSITIVE_INFINITY]) {
      let watchdogCalls = 0;
      const { clock, session } = harness({
        watchdogMs: 1_000,
        probeTimeoutMs,
        isTurnBusy: () => new Promise<boolean>(() => {}),
        onWatchdog: () => {
          watchdogCalls++;
        },
      });

      const turn = session.run("a", "m1");
      void turn.catch(() => {});
      await tick();

      clock.advance(1_000); // watchdog fires; the probe is in flight
      await tick();
      assert.equal(session.isProcessing, true);

      // Raw NaN/Infinity would clamp to ~1 ms in Node (instant timeout);
      // the fallback bound is the 5000 ms default instead.
      clock.advance(4_999);
      await tick();
      assert.equal(session.isProcessing, true);
      assert.equal(watchdogCalls, 0);

      clock.advance(1); // the default bound expires
      await tick();
      await assert.rejects(turn, /timed out waiting for the daemon response/);
      assert.equal(watchdogCalls, 1);
      assert.equal(session.isProcessing, false);
      assert.equal(clock.size, 0);
    }
  });

  test("oversize probeTimeoutMs clamps to MAX_TIMEOUT_MS (#1051)", async () => {
    let watchdogCalls = 0;
    const { clock, session } = harness({
      watchdogMs: 1_000,
      probeTimeoutMs: MAX_TIMEOUT_MS + 1_000,
      isTurnBusy: () => new Promise<boolean>(() => {}),
      onWatchdog: () => {
        watchdogCalls++;
      },
    });

    const turn = session.run("a", "m1");
    void turn.catch(() => {});
    await tick();

    clock.advance(1_000); // watchdog fires; the probe is in flight
    await tick();
    assert.equal(session.isProcessing, true);

    clock.advance(MAX_TIMEOUT_MS - 1);
    await tick();
    assert.equal(session.isProcessing, true);
    assert.equal(watchdogCalls, 0);

    clock.advance(1); // the clamped bound expires
    await tick();
    await assert.rejects(turn, /timed out waiting for the daemon response/);
    assert.equal(watchdogCalls, 1);
    assert.equal(session.isProcessing, false);
    assert.equal(clock.size, 0);
  });

  test("non-finite or negative watchdogMs disables the watchdog (#1072)", async () => {
    for (const watchdogMs of [
      Number.NaN,
      Number.POSITIVE_INFINITY,
      Number.NEGATIVE_INFINITY,
      -250,
    ]) {
      let watchdogCalls = 0;
      const { clock, gates, session } = harness({
        watchdogMs,
        onWatchdog: () => {
          watchdogCalls++;
        },
      });

      const turn = session.run("a", "m1");
      void turn.catch(() => {});
      await tick();

      // Raw NaN/Infinity would clamp to ~1 ms in Node and settle the
      // live turn; sanitized, no watchdog timer exists at all.
      clock.advance(60_000);
      await tick();
      assert.equal(session.isProcessing, true, `watchdogMs=${watchdogMs}`);
      assert.equal(watchdogCalls, 0, `watchdogMs=${watchdogMs}`);

      session.handleStreamEvent(terminal());
      gates.shift()!.resolve();
      const result = await turn;
      assert.equal(result.reason, "terminal");
      assert.equal(clock.size, 0);
    }
  });

  test("oversize watchdogMs clamps to MAX_TIMEOUT_MS (#1072)", async () => {
    let watchdogCalls = 0;
    const { clock, session } = harness({
      watchdogMs: MAX_TIMEOUT_MS + 1_000,
      onWatchdog: () => {
        watchdogCalls++;
      },
    });

    const turn = session.run("a", "m1");
    void turn.catch(() => {});
    await tick();

    clock.advance(MAX_TIMEOUT_MS - 1);
    await tick();
    assert.equal(session.isProcessing, true);
    assert.equal(watchdogCalls, 0);

    clock.advance(1); // the clamped deadline fires
    await tick();
    await assert.rejects(turn, /timed out waiting for the daemon response/);
    assert.equal(watchdogCalls, 1);
    assert.equal(session.isProcessing, false);
    assert.equal(clock.size, 0);
  });

  test("negative or -Infinity probeTimeoutMs falls back to the 5000 default (#1072)", async () => {
    for (const probeTimeoutMs of [Number.NEGATIVE_INFINITY, -5]) {
      let watchdogCalls = 0;
      const { clock, session } = harness({
        watchdogMs: 1_000,
        probeTimeoutMs,
        isTurnBusy: () => new Promise<boolean>(() => {}),
        onWatchdog: () => {
          watchdogCalls++;
        },
      });

      const turn = session.run("a", "m1");
      void turn.catch(() => {});
      await tick();

      clock.advance(1_000); // watchdog fires; the probe is in flight
      await tick();
      assert.equal(session.isProcessing, true);

      // A negative finite bound used to clamp to ~1 ms (instant
      // not-busy); the fallback is the 5000 ms default instead.
      clock.advance(4_999);
      await tick();
      assert.equal(
        session.isProcessing,
        true,
        `probeTimeoutMs=${probeTimeoutMs}`,
      );
      assert.equal(watchdogCalls, 0);

      clock.advance(1); // the default bound expires
      await tick();
      await assert.rejects(turn, /timed out waiting for the daemon response/);
      assert.equal(watchdogCalls, 1);
      assert.equal(session.isProcessing, false);
      assert.equal(clock.size, 0);
    }
  });

  test("overlapping watchdog probes cannot falsely settle a live turn (#1532)", async () => {
    const probeResolvers: ((busy: boolean) => void)[] = [];
    let probeCalls = 0;
    let watchdogCalls = 0;
    const { clock, gates, session } = harness({
      // watchdogMs < probeTimeoutMs: the re-armed deadline fires while
      // probe #1 is still in flight.
      watchdogMs: 100,
      probeTimeoutMs: 1_000,
      isTurnBusy: () => {
        probeCalls++;
        return new Promise<boolean>((resolve) => {
          probeResolvers.push(resolve);
        });
      },
      onWatchdog: () => {
        watchdogCalls++;
      },
    });

    const turn = session.run("a", "m1");
    void turn.catch(() => {});
    await tick();

    clock.advance(100); // watchdog fires; probe #1 is in flight
    await tick();
    assert.equal(probeCalls, 1);
    assert.equal(session.isProcessing, true);

    // Activity during probe #1 re-arms the idle deadline.
    session.handleStreamEvent(chunk("live"));
    await tick();

    clock.advance(100); // second deadline fires while probe #1 is in flight
    await tick();
    // The second fire must not start an overlapping probe that resets
    // the activity seen during probe #1.
    assert.equal(probeCalls, 1);

    // Probe #1 resolves not-busy, but the chunk arrived during it: the
    // live turn must survive and the watchdog must not fire.
    probeResolvers[0](false);
    await tick();
    assert.equal(watchdogCalls, 0);
    assert.equal(session.isProcessing, true);

    // The turn then terminates normally.
    session.handleStreamEvent(terminal());
    gates.shift()!.resolve();
    const result = await turn;
    assert.equal(result.reason, "terminal");
    assert.equal(result.text, "live");
    assert.equal(clock.size, 0);
  });

  test("dispose during an in-flight probe cannot settle a disposed turn", async () => {
    let resolveProbe!: (busy: boolean) => void;
    const probe = new Promise<boolean>((resolve) => {
      resolveProbe = resolve;
    });
    let watchdogCalls = 0;
    const { clock, session } = harness({
      watchdogMs: 1_000,
      isTurnBusy: () => probe,
      onWatchdog: () => {
        watchdogCalls++;
      },
    });

    const turn = session.run("a", "m1");
    void turn.catch(() => {});
    await tick();

    clock.advance(1_000); // watchdog fires; probe is in flight
    await tick();
    assert.equal(session.isProcessing, true);

    session.dispose();
    assert.equal(session.isProcessing, false);

    // A late probe resolution must be inert: no settle, no re-arm, no leak.
    resolveProbe(true);
    await tick();
    assert.equal(clock.size, 0);

    await assert.rejects(turn, (err: Error & { turnReason?: string }) => {
      assert.equal(err.turnReason, "disposed");
      assert.match(err.message, /disposed/);
      return true;
    });
    assert.equal(watchdogCalls, 0);
    assert.equal(session.isProcessing, false);
  });
});

describe("TurnSession onSettled awaited hook (#959)", () => {
  /** A hook whose first call blocks on a test-controlled gate. */
  function gatedHook() {
    const calls: { key: string; reason: string; text: string }[] = [];
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let first = true;
    const hook = async (
      key: string,
      result: { text: string; reason: string },
    ) => {
      calls.push({ key, reason: result.reason, text: result.text });
      if (first) {
        first = false;
        await gate;
      }
    };
    return { calls, hook, release: () => release() };
  }

  test("is awaited before run() resolves and holds the slot meanwhile", async () => {
    const { calls, hook, release } = gatedHook();
    const { gates, session } = harness({ onSettled: hook });

    let settled = false;
    const turn = session.run("a", "m1").then((result) => {
      settled = true;
      return result;
    });
    session.handleStreamEvent(chunk("answer"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();

    // The terminal event settled the turn, but run() has not resolved:
    // the hook is still in flight and the slot is still held.
    assert.equal(settled, false);
    assert.equal(session.activeKey, "a");
    assert.deepEqual(calls, [{ key: "a", reason: "terminal", text: "answer" }]);

    release();
    const result = await turn;
    assert.equal(settled, true);
    assert.equal(result.text, "answer");
    assert.equal(session.activeKey, null);
    assert.equal(session.isProcessing, false);
  });

  test("delays the next queued submit until the hook completes (queue mode)", async () => {
    const order: string[] = [];
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    let first = true;
    const { gates, submits, session } = harness({
      onSettled: async (key, result) => {
        order.push(`hook:${key}:${result.reason}`);
        if (first) {
          first = false;
          await firstGate;
        }
      },
    });

    assert.equal(session.submit("a", "m1"), true);
    assert.equal(session.submit("a", "m2"), true);
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();

    // m1 settled but its hook is gated: m2 must not have submitted yet.
    assert.deepEqual(submits, ["m1"]);
    assert.deepEqual(order, ["hook:a:terminal"]);

    releaseFirst();
    await tick();
    assert.deepEqual(submits, ["m1", "m2"]);

    session.handleStreamEvent(terminal());
    gates[1].resolve();
    await tick();
    assert.equal(session.isProcessing, false);
    assert.deepEqual(order, ["hook:a:terminal", "hook:a:terminal"]);
  });

  test("a second run() still rejects TurnBusyError while the hook is gated", async () => {
    const { hook, release } = gatedHook();
    const { gates, session } = harness({ onSettled: hook });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();

    await assert.rejects(session.run("b", "m2"), TurnBusyError);

    release();
    await turn;
    assert.equal(session.isProcessing, false);
  });

  test("a hook rejection on success is swallowed and the result preserved", async () => {
    const { gates, session } = harness({
      onSettled: async () => {
        throw new Error("send failed");
      },
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(chunk("answer"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();

    assert.equal((await turn).text, "answer");
    assert.equal(session.activeKey, null);
    assert.equal(session.isProcessing, false);
  });

  test("a hook rejection on a terminal error preserves the original error", async () => {
    const { gates, session } = harness({
      onSettled: async () => {
        throw new Error("send failed");
      },
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent({
      type: "error",
      message: "daemon boom",
      client_id: 1,
    });
    gates[0].resolve();

    await assert.rejects(turn, (err: Error & { turnReason?: string }) => {
      assert.equal(err.message, "daemon boom");
      assert.equal(err.turnReason, "terminal");
      return true;
    });
    assert.equal(session.isProcessing, false);
  });

  test("fires once per settle reason: backstop, watchdog, rpc_error, disposed", async () => {
    const reasons: string[] = [];
    const onSettled = async (_key: string, result: { reason: string }) => {
      reasons.push(result.reason);
    };

    // Backstop: RPC resolves, no terminal event.
    {
      const { gates, session } = harness({ onSettled });
      const turn = session.run("a", "m1");
      void turn.catch(() => {});
      gates[0].resolve();
      await assert.rejects(turn, /timed out waiting/);
    }
    // Watchdog: idle deadline with no events and no probe.
    {
      const { clock, session } = harness({ onSettled, watchdogMs: 1_000 });
      const turn = session.run("a", "m1");
      void turn.catch(() => {});
      await tick();
      clock.advance(1_000);
      await assert.rejects(turn, /timed out waiting/);
    }
    // RPC error: submit rejects.
    {
      const { gates, session } = harness({ onSettled });
      const turn = session.run("a", "m1");
      void turn.catch(() => {});
      gates[0].reject(new Error("rpc unavailable"));
      await assert.rejects(turn, /rpc unavailable/);
    }
    // Disposed mid-turn.
    {
      const { session } = harness({ onSettled });
      const turn = session.run("a", "m1");
      void turn.catch(() => {});
      session.dispose();
      await assert.rejects(turn, /disposed/);
    }

    assert.deepEqual(reasons, [
      "backstop",
      "watchdog",
      "rpc_error",
      "disposed",
    ]);
  });

  test("fires exactly once when terminal and backstop race", async () => {
    let hookCalls = 0;
    const { gates, session } = harness({
      onSettled: async () => {
        hookCalls++;
      },
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(terminal());
    gates[0].resolve(); // backstop fires second and must be a no-op
    await turn;
    assert.equal(hookCalls, 1);
  });

  test("is not called when run() is rejected as busy before starting", async () => {
    let hookCalls = 0;
    const { gates, session } = harness({
      onSettled: async () => {
        hookCalls++;
      },
    });

    const turn = session.run("a", "m1");
    await assert.rejects(session.run("b", "m2"), TurnBusyError);
    assert.equal(hookCalls, 0);

    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await turn;
    assert.equal(hookCalls, 1);
  });

  test("dispose during a gated hook unblocks the caller and reuse stays safe", async () => {
    const { calls, hook, release } = gatedHook();
    const { gates, session } = harness({ onSettled: hook });

    const turn1 = session.run("a", "m1");
    session.handleStreamEvent(chunk("answer"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();
    assert.equal(session.activeKey, "a"); // hook gated, slot held

    session.dispose();
    // The caller unblocks with its original terminal result even though
    // the hook never resolved: dispose abandons the hook wait.
    const result1 = await turn1;
    assert.equal(result1.text, "answer");
    assert.equal(result1.reason, "terminal");

    // Reuse the same session and key (the Feishu reset pattern): m2 owns
    // the slot now, and releasing m1's stale hook must not free it.
    const turn2 = session.run("a", "m2");
    assert.equal(session.activeKey, "a");
    release();
    await tick();
    assert.equal(session.activeKey, "a");

    session.handleStreamEvent(chunk("second"));
    session.handleStreamEvent(terminal());
    gates[1].resolve();
    const result2 = await turn2;
    assert.equal(result2.text, "second");
    assert.equal(session.activeKey, null);
    assert.equal(session.isProcessing, false);
    assert.deepEqual(calls, [
      { key: "a", reason: "terminal", text: "answer" },
      { key: "a", reason: "terminal", text: "second" },
    ]);
  });

  test("queue mode: hook rejection does not mask the turn error routed to onTurnError", async () => {
    const turnErrors: { key: string; message: string; reason?: string }[] = [];
    let first = true;
    const { gates, submits, session } = harness({
      onSettled: async () => {
        if (first) {
          first = false;
          throw new Error("send failed");
        }
      },
      onTurnError: (key, error) =>
        turnErrors.push({
          key,
          message: error.message,
          reason: (error as Error & { turnReason?: string }).turnReason,
        }),
    });

    assert.equal(session.submit("a", "m1"), true);
    assert.equal(session.submit("a", "m2"), true);
    session.handleStreamEvent({
      type: "error",
      message: "daemon boom",
      client_id: 1,
    });
    gates[0].resolve();
    await tick();

    // onTurnError receives the turn's own terminal error, not the hook's
    // send failure, and the queue still drains m2.
    assert.deepEqual(turnErrors, [
      { key: "a", message: "daemon boom", reason: "terminal" },
    ]);
    assert.deepEqual(submits, ["m1", "m2"]);

    session.handleStreamEvent(terminal());
    gates[1].resolve();
    await tick();
    assert.equal(session.isProcessing, false);
  });

  test("hook receives a copy: mutating it cannot change the caller's result", async () => {
    const { gates, session } = harness({
      onSettled: async (_key, result) => {
        result.text = "hacked";
        result.error = new Error("hacked");
      },
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(chunk("answer"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();

    const result = await turn;
    assert.equal(result.text, "answer");
    assert.equal(result.error, undefined);
  });

  test("settleHookTimeoutMs abandons a hung hook and releases the slot", async () => {
    const { calls, hook, release } = gatedHook();
    const { clock, gates, session } = harness({
      onSettled: hook,
      settleHookTimeoutMs: 500,
    });

    let settled = false;
    const turn = session.run("a", "m1").then((result) => {
      settled = true;
      return result;
    });
    session.handleStreamEvent(chunk("answer"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();
    assert.equal(settled, false);
    assert.equal(session.activeKey, "a");
    assert.deepEqual(calls, [{ key: "a", reason: "terminal", text: "answer" }]);

    clock.advance(500); // the opt-in bound expires
    await tick();
    const result = await turn;
    assert.equal(settled, true);
    assert.equal(result.text, "answer");
    assert.equal(result.reason, "terminal");
    assert.equal(session.activeKey, null);
    assert.equal(session.isProcessing, false);
    assert.equal(clock.size, 0);

    // The abandoned hook keeps running unobserved; its late completion
    // must not disturb the released slot.
    release();
    await tick();
    assert.equal(session.isProcessing, false);
  });

  test("a hook settling before the bound clears its timer", async () => {
    const { clock, gates, session } = harness({
      onSettled: async () => {},
      settleHookTimeoutMs: 500,
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(chunk("answer"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();

    const result = await turn;
    assert.equal(result.text, "answer");
    assert.equal(clock.size, 0);
    clock.advance(1_000); // a leaked timer would fire here; nothing may happen
    await tick();
    assert.equal(session.isProcessing, false);
  });

  test("settleHookTimeoutMs preserves the terminal error and turnReason", async () => {
    const { hook } = gatedHook();
    const { clock, gates, session } = harness({
      onSettled: hook,
      settleHookTimeoutMs: 500,
    });

    const turn = session.run("a", "m1");
    const captured = turn.catch((err: Error) => err);
    session.handleStreamEvent({
      type: "error",
      message: "daemon boom",
      client_id: 1,
    });
    gates[0].resolve();
    await tick();

    clock.advance(500);
    await tick();
    const err = (await captured) as Error & { turnReason?: string };
    assert.match(err.message, /daemon boom/);
    assert.equal(err.turnReason, "terminal");
    assert.equal(session.isProcessing, false);
    assert.equal(clock.size, 0);
  });

  test("queue mode: a timed-out hook releases the slot for the next turn", async () => {
    const { hook } = gatedHook();
    const { clock, gates, submits, session } = harness({
      onSettled: hook,
      settleHookTimeoutMs: 500,
    });

    assert.equal(session.submit("a", "m1"), true);
    assert.equal(session.submit("a", "m2"), true);
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();
    assert.deepEqual(submits, ["m1"]); // first hook still in flight

    clock.advance(500);
    await tick();
    assert.deepEqual(submits, ["m1", "m2"]); // slot released, queue drains

    session.handleStreamEvent(terminal());
    gates[1].resolve();
    await tick();
    assert.equal(session.isProcessing, false);
    assert.equal(clock.size, 0);
  });

  test("a hook rejecting after the bound expires is absorbed (never unhandled)", async () => {
    let rejectGate!: (err: Error) => void;
    const gate = new Promise<void>((_resolve, reject) => {
      rejectGate = reject;
    });
    const unhandled: unknown[] = [];
    const onUnhandled = (err: unknown) => {
      unhandled.push(err);
    };
    process.on("unhandledRejection", onUnhandled);
    try {
      const { clock, gates, session } = harness({
        onSettled: async () => {
          await gate;
        },
        settleHookTimeoutMs: 500,
      });

      const turn = session.run("a", "m1");
      session.handleStreamEvent(chunk("answer"));
      session.handleStreamEvent(terminal());
      gates[0].resolve();
      await tick();

      clock.advance(500); // bound expires; the wait is abandoned
      const result = await turn;
      assert.equal(result.text, "answer");
      assert.equal(result.reason, "terminal");

      // The abandoned hook now rejects late: the race's handlers must
      // absorb it — no unhandled rejection, no disturbed slot.
      rejectGate(new Error("late send failure"));
      await tick();
      await tick();
      assert.deepEqual(unhandled, []);
      assert.equal(session.isProcessing, false);
    } finally {
      process.off("unhandledRejection", onUnhandled);
    }
  });

  test("a hook rejecting before the bound is swallowed and clears its timer", async () => {
    const { clock, gates, session } = harness({
      onSettled: async () => {
        throw new Error("send failed");
      },
      settleHookTimeoutMs: 500,
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(chunk("answer"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();

    const result = await turn;
    assert.equal(result.text, "answer");
    assert.equal(result.reason, "terminal");
    assert.equal(clock.size, 0);
    clock.advance(1_000); // a leaked timer would fire here; nothing may happen
    await tick();
    assert.equal(session.isProcessing, false);
  });

  test("settleHookTimeoutMs 0, NaN, or Infinity means unbounded (no timer armed)", async () => {
    for (const settleHookTimeoutMs of [
      0,
      Number.NaN,
      Number.POSITIVE_INFINITY,
    ]) {
      const { hook, release } = gatedHook();
      const { clock, gates, session } = harness({
        onSettled: hook,
        settleHookTimeoutMs,
      });

      let settled = false;
      const turn = session.run("a", "m1").then((result) => {
        settled = true;
        return result;
      });
      session.handleStreamEvent(terminal());
      gates[0].resolve();
      await tick();

      clock.advance(60_000);
      await tick();
      assert.equal(
        settled,
        false,
        `bound ${settleHookTimeoutMs} must not abandon the wait`,
      );
      assert.equal(clock.size, 0);

      release();
      const result = await turn;
      assert.equal(settled, true);
      assert.equal(result.reason, "terminal");
    }
  });

  test("oversize settleHookTimeoutMs clamps to MAX_TIMEOUT_MS (#1051)", async () => {
    const { hook, release } = gatedHook();
    const { clock, gates, session } = harness({
      onSettled: hook,
      settleHookTimeoutMs: MAX_TIMEOUT_MS + 1_000,
    });

    let settled = false;
    const turn = session.run("a", "m1").then((result) => {
      settled = true;
      return result;
    });
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();

    // Raw oversize would clamp to ~1 ms in Node and abandon instantly;
    // the clamped bound holds the wait until MAX_TIMEOUT_MS.
    clock.advance(MAX_TIMEOUT_MS - 1);
    await tick();
    assert.equal(settled, false);

    clock.advance(1); // the clamped bound expires
    await tick();
    const result = await turn;
    assert.equal(settled, true);
    assert.equal(result.reason, "terminal");
    assert.equal(clock.size, 0);
    release();
  });

  test("dispose during a bounded hook wait unblocks with the original result and clears the timer", async () => {
    const { hook } = gatedHook();
    const { clock, gates, session } = harness({
      onSettled: hook,
      settleHookTimeoutMs: 500,
    });

    const turn = session.run("a", "m1");
    session.handleStreamEvent(chunk("answer"));
    session.handleStreamEvent(terminal());
    gates[0].resolve();
    await tick();
    assert.equal(session.activeKey, "a");

    session.dispose();
    const result = await turn;
    assert.equal(result.text, "answer");
    assert.equal(result.reason, "terminal");
    assert.equal(clock.size, 0);
    assert.equal(session.isProcessing, false);
  });
});

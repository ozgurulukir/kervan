/**
 * Single-turn lifecycle for the shared turn-session protocol: submit→terminal
 * correlation, the RPC-response backstop, and the optional idle watchdog.
 * Queue/admission state lives in `TurnSession`; this runner never reads it.
 */

import { createLogger } from "../logger.js";
import {
  MAX_TIMEOUT_MS,
  type TurnEvent,
  type TurnResult,
  type TurnSettleReason,
  type TurnSessionOptions,
  type TurnSessionTimers,
} from "./turnSessionTypes.js";
import { awaitSettledHook } from "./turnSettleHook.js";

// Keep the original category so log output is unchanged by the split.
const log = createLogger("turnSession");

const LOST_TURN_MESSAGE =
  "Turn response was lost (timed out waiting for the daemon response) — please retry.";
const DISPOSED_MESSAGE = "Turn session disposed before the daemon responded.";
const DEFAULT_PROBE_TIMEOUT_MS = 5000;

type WatchdogHandle = ReturnType<TurnSessionTimers["setTimeout"]>;

interface PendingTurn<TKey> {
  key: TKey;
  seq: number;
  resolve: (result: TurnResult) => void;
  accumulated: string;
  watchdog: WatchdogHandle | null;
  /**
   * In-flight watchdog probe for THIS turn, if any. Kept per-turn (not on
   * the runner) so an overlapping fire() for the same turn can never reset
   * the shared `probing`/`eventDuringProbe` state and let a stale probe
   * settle a live turn (#1532).
   */
  probe: { eventDuringProbe: boolean } | null;
}

export class TurnRunner<TKey> {
  private pending: PendingTurn<TKey> | null = null;
  private seq = 0;
  private generation = 0;
  /** Abandons the in-flight `onSettled` wait on dispose (see run()). */
  private settleHookAbort: (() => void) | null = null;

  constructor(
    private readonly opts: TurnSessionOptions<TKey>,
    private readonly timers: TurnSessionTimers,
    private readonly getWatchdogMs: () => number,
  ) {}

  get hasWatchdog(): boolean {
    return this.pending?.watchdog != null;
  }

  async run(key: TKey, text: string): Promise<TurnResult> {
    const seq = ++this.seq;
    this.generation++;
    let resolveTurn!: (result: TurnResult) => void;
    const done = new Promise<TurnResult>((resolve) => {
      resolveTurn = resolve;
    });
    const pending: PendingTurn<TKey> = {
      key,
      seq,
      resolve: resolveTurn,
      accumulated: "",
      watchdog: null,
      probe: null,
    };
    this.pending = pending;
    this.schedule();

    // Track the RPC independently of the terminal wait: a hung submit RPC
    // must not block the watchdog from releasing this turn's slot.
    let submitPromise: Promise<unknown>;
    try {
      submitPromise = this.opts.submit(text, key);
    } catch (err) {
      submitPromise = Promise.reject(err);
    }
    void submitPromise
      .then(async () => {
        if (this.opts.flushNotifications) {
          try {
            await this.opts.flushNotifications();
          } catch {
            // Ignore flush errors; fall through to the backstop check.
          }
        }
        // The daemon writes the terminal event before the RPC response on the
        // ordered socket, so a still-pending turn here lost its terminal event.
        this.settle(seq, {
          text: pending.accumulated,
          error: new Error(LOST_TURN_MESSAGE),
          reason: "backstop",
        });
      })
      .catch((err: unknown) => {
        this.settle(seq, {
          text: pending.accumulated,
          error: err instanceof Error ? err : new Error(String(err)),
          reason: "rpc_error",
        });
      });

    const result = await done;
    // Awaited settle hook (#959): the turn is settled (pending cleared,
    // watchdog disarmed) but `TurnSession` still holds the slot until
    // this `run()` returns — so a gateway awaiting here sends its final
    // answer before the next turn can submit. A throwing hook is
    // logged and swallowed, mirroring `onEvent`: it must never
    // misreport a send failure as the turn's own error. The hook gets a
    // copy of the result so it cannot mutate the caller's outcome (the
    // `error` object itself is shared), and `dispose()` abandons the
    // wait via the race below so a gated hook cannot hang the caller
    // on a dead session — the hook promise itself keeps running
    // unobserved (its late rejection is absorbed by the race).
    const onSettled = this.opts.onSettled;
    if (onSettled) {
      let abort!: () => void;
      const abandoned = new Promise<void>((resolve) => {
        abort = resolve;
      });
      this.settleHookAbort = abort;
      try {
        await awaitSettledHook(
          onSettled,
          this.opts.settleHookTimeoutMs,
          this.timers,
          key,
          result,
          abandoned,
        );
      } catch (err) {
        log.error(
          `onSettled hook threw (key=${String(key)}, reason=${result.reason}): ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      } finally {
        if (this.settleHookAbort === abort) this.settleHookAbort = null;
      }
    }
    if (result.error) {
      const err = result.error as Error & { turnReason?: TurnSettleReason };
      err.turnReason = result.reason;
      throw err;
    }
    return result;
  }

  /** Correlate an already-owned `stream/event` notification. */
  handleStreamEvent(params: unknown): void {
    const event = params as TurnEvent;
    if (!event?.type) return;
    const pending = this.pending;
    if (!pending) return; // late/foreign terminal or event for a settled turn
    // Every owned event is activity: reset the idle deadline. Remember an
    // arrival during a probe so fire() never settles a live turn (§4.4).
    if (pending.probe) pending.probe.eventDuringProbe = true;
    this.schedule();
    try {
      this.opts.onEvent?.(pending.key, event, pending.accumulated);
    } catch (err) {
      // A throwing gateway hook must not corrupt accumulation or skip the
      // terminal settle below — correlation state stays consistent.
      log.error(
        `onEvent hook threw: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
    if (event.type === "assistant_chunk") {
      pending.accumulated +=
        typeof event.content === "string" ? event.content : "";
      return;
    }
    if (event.type === "result" || event.type === "error") {
      const message =
        typeof event.message === "string" ? event.message : "Unknown error";
      const error = event.type === "error" ? new Error(message) : undefined;
      this.settle(pending.seq, {
        text: pending.accumulated,
        error,
        reason: "terminal",
      });
    }
  }

  /** Settle an in-flight turn so awaiting callers reject instead of hanging.
   *  Also abandons an in-flight `onSettled` wait (the turn already settled,
   *  so there is no pending turn to reject): the caller unblocks with its
   *  original result/error instead of hanging on a gated hook. */
  dispose(): void {
    this.settleHookAbort?.();
    if (this.pending) {
      // settle() clears the watchdog and bumps the generation.
      this.settle(this.pending.seq, {
        text: this.pending.accumulated,
        error: new Error(DISPOSED_MESSAGE),
        reason: "disposed",
      });
    }
  }

  /** (Re-)arm the idle deadline for the current pending turn. */
  private schedule(): void {
    const pending = this.pending;
    if (!pending) return;
    // Sanitize like the settle-hook bound (#1072): raw NaN passes the
    // old `ms <= 0` guard (NaN comparisons are false) and Infinity /
    // oversize reach `setTimeout`, which clamps them to ~1 ms and
    // settles a live turn. Non-positive or non-finite disables the
    // watchdog; finite oversize clamps to MAX_TIMEOUT_MS.
    const requested = this.getWatchdogMs();
    if (!(requested > 0) || !Number.isFinite(requested)) return;
    const ms = Math.min(requested, MAX_TIMEOUT_MS);
    if (pending.watchdog != null) this.timers.clearTimeout(pending.watchdog);
    const gen = this.generation;
    pending.watchdog = this.timers.setTimeout(() => {
      void this.fire(gen).catch((err: unknown) => {
        log.error(
          `watchdog fire failed: ${err instanceof Error ? err.message : String(err)}`,
        );
      });
    }, ms);
    pending.watchdog?.unref?.();
  }

  /** Bound every isTurnBusy call by the runner's own timeout, not the transport's. */
  private async probe(fn: () => Promise<boolean>): Promise<boolean> {
    const result = Promise.resolve()
      .then(fn)
      .catch(() => false);
    // Local bound: overlapping probes cannot clobber a shared timer handle.
    // Non-finite values fall back to the default and oversize finite
    // values clamp to MAX_TIMEOUT_MS: raw NaN/Infinity/>2^31-1 would
    // reach `setTimeout` and clamp to ~1 ms, instantly counting every
    // probe as not busy and letting the watchdog settle a live turn
    // (#1051, mirroring the settle-hook hardening in #1050). Negative
    // finite values also fall back to the default (#1072): they used
    // to pass `Math.min` unchanged into `setTimeout` (clamped to 1 ms
    // with a warning) while -Infinity fell back — asymmetric. `0` is
    // preserved: it times out immediately by design.
    const requested = this.opts.probeTimeoutMs ?? DEFAULT_PROBE_TIMEOUT_MS;
    const probeTimeoutMs =
      Number.isFinite(requested) && requested >= 0
        ? Math.min(requested, MAX_TIMEOUT_MS)
        : DEFAULT_PROBE_TIMEOUT_MS;
    const timer: { handle?: WatchdogHandle } = {};
    const timeout = new Promise<boolean>((resolve) => {
      timer.handle = this.timers.setTimeout(
        () => resolve(false),
        probeTimeoutMs,
      );
    });
    try {
      return await Promise.race([result, timeout]);
    } finally {
      if (timer.handle) this.timers.clearTimeout(timer.handle);
    }
  }

  /** Invoke the real watchdog hook with the settled turn's key. */
  private onFire(key: TKey): void {
    this.opts.onWatchdog?.(key);
  }

  private async fire(gen: number): Promise<void> {
    if (gen !== this.generation) return; // stale callback from an older turn
    const pending = this.pending;
    if (!pending) return;
    const key = pending.key;
    if (!this.opts.isTurnBusy) {
      // No probe hook: today's absolute behaviour, pinned by the silence test.
      if (
        this.settle(pending.seq, {
          text: pending.accumulated,
          error: new Error(LOST_TURN_MESSAGE),
          reason: "watchdog",
        })
      )
        this.onFire(key);
      return;
    }
    // One in-flight probe per turn: when watchdogMs < probeTimeoutMs the
    // re-armed deadline fires while this probe is still running. Starting
    // a second probe (or resetting the shared flags on it) let the first
    // probe resolve false and settle a live turn (#1532). The in-flight
    // probe's completion re-arms via schedule() below, so the second
    // fire() is a no-op here (probe() always completes, :234).
    if (pending.probe) return;
    const probeState = { eventDuringProbe: false };
    pending.probe = probeState;
    const busy = await this.probe(this.opts.isTurnBusy);
    // Clear only our own probe: a stale completion must not clobber a
    // newer turn's (or this turn's restarted) probe state.
    if (pending.probe === probeState) pending.probe = null;
    if (gen !== this.generation) return; // settled while probing
    if (this.pending !== pending) return;
    if (busy || probeState.eventDuringProbe) {
      this.schedule(); // daemon still alive — reset the idle deadline
      return;
    }
    if (
      this.settle(pending.seq, {
        text: pending.accumulated,
        error: new Error(LOST_TURN_MESSAGE),
        reason: "watchdog",
      })
    )
      this.onFire(key);
  }

  private settle(seq: number, result: TurnResult): boolean {
    const pending = this.pending;
    if (!pending || pending.seq !== seq) return false;
    this.pending = null;
    this.generation++;
    if (pending.watchdog != null) this.timers.clearTimeout(pending.watchdog);
    pending.resolve(result);
    return true;
  }
}

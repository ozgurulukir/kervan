/**
 * Shared turn-session protocol for chat gateways. Owns the single active-turn
 * slot, bounded per-key queues, waiting-set retry, submit→terminal correlation,
 * the RPC-response backstop, and an optional watchdog. Gateways supply
 * `submit(text, key)` and transport hooks; concurrency state lives here.
 */

import { createLogger } from "../logger.js";
import { isOwnStreamEvent } from "./streamOwnership.js";
import { retryDelayMs } from "./sessionManager.js";
import {
  DEFAULT_TIMERS,
  TurnBusyError,
  type TurnEvent,
  type TurnResult,
  type TurnSettleReason,
  type TurnSessionOptions,
  type TurnSessionTimers,
} from "./turnSessionTypes.js";

export * from "./turnSessionTypes.js";

const log = createLogger("turnSession");

const LOST_TURN_MESSAGE =
  "Turn response was lost (timed out waiting for the daemon response) — please retry.";
const DISPOSED_MESSAGE = "Turn session disposed before the daemon responded.";

type WatchdogHandle = ReturnType<TurnSessionTimers["setTimeout"]>;

interface PendingTurn<TKey> {
  key: TKey;
  seq: number;
  resolve: (result: TurnResult) => void;
  accumulated: string;
  watchdog: WatchdogHandle | null;
}

export class TurnSession<TKey> {
  private readonly opts: TurnSessionOptions<TKey>;
  private readonly timers: TurnSessionTimers;
  private readonly queues = new Map<TKey, string[]>();
  private readonly processing = new Set<TKey>();
  private readonly waiting = new Set<TKey>();
  private active: TKey | null = null;
  private pending: PendingTurn<TKey> | null = null;
  private seq = 0;
  private retryCount = 0;
  private retryTimer: WatchdogHandle | null = null;
  private ownClientId: number | null;

  watchdogMs: number;

  constructor(opts: TurnSessionOptions<TKey>) {
    this.opts = opts;
    this.timers = opts.timers ?? DEFAULT_TIMERS;
    this.watchdogMs = opts.watchdogMs ?? 0;
    this.ownClientId = opts.ownClientId ?? null;
  }

  get isProcessing(): boolean {
    return this.active !== null;
  }

  get activeKey(): TKey | null {
    return this.active;
  }

  get hasWatchdog(): boolean {
    return this.pending?.watchdog != null;
  }

  queueLength(key: TKey): number {
    return this.queues.get(key)?.length ?? 0;
  }

  /** Track a `client_id_changed` notification and retry parked turns. */
  setClientId(next: number | null): void {
    if (next === this.ownClientId) return;
    this.ownClientId = next;
    if (this.waiting.size === 0) return;
    // One pending retry at a time: the newest change wins, so repeated
    // notifications cannot stack timers (and the timer is unref'd so a
    // scheduled retry never keeps the process alive on its own).
    if (this.retryTimer != null) this.timers.clearTimeout(this.retryTimer);
    const { retryBaseMs, retryMaxMs } = this.opts;
    const delay = retryDelayMs(++this.retryCount, retryBaseMs, retryMaxMs);
    this.retryTimer = this.timers.setTimeout(() => {
      this.retryTimer = null;
      this.retryCount = 0;
      this.retryWaiting();
    }, delay);
    this.retryTimer.unref?.();
  }

  /** Enqueue a prompt and start its drain loop. `false` means the cap was hit. */
  submit(key: TKey, text: string): boolean {
    const queue = this.queues.get(key) ?? [];
    if (queue.length >= (this.opts.maxQueueLength ?? 5)) return false;
    queue.push(text);
    this.queues.set(key, queue);
    void this.drain(key);
    return true;
  }

  /**
   * Direct turn for gateways that reject while busy (no queue). The key is
   * registered in `processing`, so a `submit()` for the same key queues
   * behind this turn instead of starting a second runTurn over one slot.
   */
  async run(key: TKey, text: string): Promise<TurnResult> {
    if (this.active !== null || this.processing.has(key))
      throw new TurnBusyError();
    this.processing.add(key);
    this.active = key;
    try {
      return await this.runTurn(key, text);
    } finally {
      this.processing.delete(key);
      if (this.active === key) this.active = null;
      // Messages queued behind this direct turn drain before other keys'
      // waiters get the slot.
      if (this.queues.get(key)?.length) void this.drain(key);
      this.retryWaiting();
    }
  }

  /** Feed a daemon `stream/event` notification into the correlation state. */
  handleStreamEvent(params: unknown): void {
    if (!isOwnStreamEvent(params, this.ownClientId)) return;
    const event = params as TurnEvent;
    if (!event?.type) return;
    const pending = this.pending;
    if (!pending) return; // late/foreign terminal or event for a settled turn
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

  dispose(): void {
    if (this.retryTimer != null) {
      this.timers.clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    if (this.pending) {
      // Settle so awaiting run()/drain() callers reject instead of hanging
      // on a turn that can no longer complete; settle() clears the watchdog.
      this.settle(this.pending.seq, {
        text: this.pending.accumulated,
        error: new Error(DISPOSED_MESSAGE),
        reason: "disposed",
      });
    }
    this.active = null;
    this.queues.clear();
    this.waiting.clear();
    this.processing.clear();
  }

  private async drain(key: TKey): Promise<void> {
    if (this.processing.has(key)) return;
    this.processing.add(key);
    try {
      while (this.queues.get(key)?.length) {
        if (this.active !== null && this.active !== key) {
          // Park without retrying: another key owns the slot, so a retry here
          // would just re-park this key forever. The slot owner retries us.
          this.waiting.add(key);
          this.opts.onBusy?.(key);
          return;
        }
        const text = this.queues.get(key)!.shift()!;
        this.active = key;
        try {
          await this.runTurn(key, text);
        } catch (err) {
          // Queue mode has no caller to reject into: route the failure to
          // the gateway hook (or the log) instead of an unhandled rejection.
          const error = err as Error;
          if (this.opts.onTurnError) this.opts.onTurnError(key, error);
          else log.error(`turn failed (key=${String(key)}): ${error.message}`);
        }
      }
    } finally {
      this.processing.delete(key);
      // Only the turn that actually held the slot may release it and wake
      // the waiting set; a parked drain must not recurse into retryWaiting.
      if (this.active === key) {
        this.active = null;
        this.retryWaiting();
      }
      // An enqueue racing the final empty-check must not strand its message.
      if (this.active === null && this.queues.get(key)?.length)
        void this.drain(key);
    }
  }

  private async runTurn(key: TKey, text: string): Promise<TurnResult> {
    const seq = ++this.seq;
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
    };
    this.pending = pending;

    if (this.watchdogMs > 0) {
      pending.watchdog = this.timers.setTimeout(() => {
        const settled = this.settle(seq, {
          text: pending.accumulated,
          error: new Error(LOST_TURN_MESSAGE),
          reason: "watchdog",
        });
        if (settled) this.opts.onWatchdog?.(key);
      }, this.watchdogMs);
      pending.watchdog?.unref?.();
    }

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
    if (result.error) {
      const err = result.error as Error & { turnReason?: TurnSettleReason };
      err.turnReason = result.reason;
      throw err;
    }
    return result;
  }

  private settle(seq: number, result: TurnResult): boolean {
    const pending = this.pending;
    if (!pending || pending.seq !== seq) return false;
    this.pending = null;
    if (pending.watchdog != null) this.timers.clearTimeout(pending.watchdog);
    pending.resolve(result);
    return true;
  }

  private retryWaiting(): void {
    if (this.waiting.size === 0) return;
    const waiters = [...this.waiting];
    this.waiting.clear();
    for (const key of waiters) void this.drain(key);
  }
}

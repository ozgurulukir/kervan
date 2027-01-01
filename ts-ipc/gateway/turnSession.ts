/**
 * Shared turn-session protocol for chat gateways. Owns the single active-turn
 * slot, bounded per-key queues, waiting-set retry, and delegates each turn's
 * lifecycle to `TurnRunner`. Gateways supply `submit(text, key)` and transport
 * hooks; concurrency state lives here.
 */

import { createLogger } from "../logger.js";
import { isOwnStreamEvent } from "./streamOwnership.js";
import { retryDelayMs } from "./sessionManager.js";
import { TurnRunner } from "./turnRunner.js";
import {
  DEFAULT_TIMERS,
  TurnBusyError,
  type TurnResult,
  type TurnSessionOptions,
  type TurnSessionTimers,
} from "./turnSessionTypes.js";

export * from "./turnSessionTypes.js";

const log = createLogger("turnSession");

type WatchdogHandle = ReturnType<TurnSessionTimers["setTimeout"]>;

export class TurnSession<TKey> {
  private readonly opts: TurnSessionOptions<TKey>;
  private readonly timers: TurnSessionTimers;
  private readonly queues = new Map<TKey, string[]>();
  private readonly processing = new Set<TKey>();
  private readonly waiting = new Set<TKey>();
  private active: TKey | null = null;
  /** Bumped by dispose(): stale run/drain finally blocks (e.g. a turn
   *  whose gated `onSettled` hook outlived dispose) must not clear a
   *  reused session's slot state by key — same-key reuse would
   *  otherwise free the new turn's slot. */
  private generation = 0;
  private retryCount = 0;
  private retryTimer: WatchdogHandle | null = null;
  private ownClientId: number | null;
  private readonly runner: TurnRunner<TKey>;

  watchdogMs: number;

  constructor(opts: TurnSessionOptions<TKey>) {
    this.opts = opts;
    this.timers = opts.timers ?? DEFAULT_TIMERS;
    this.watchdogMs = opts.watchdogMs ?? 0;
    this.ownClientId = opts.ownClientId ?? null;
    this.runner = new TurnRunner<TKey>(
      opts,
      this.timers,
      () => this.watchdogMs,
    );
  }

  get isProcessing(): boolean {
    return this.active !== null;
  }

  get activeKey(): TKey | null {
    return this.active;
  }

  get hasWatchdog(): boolean {
    return this.runner.hasWatchdog;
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
   * behind this turn instead of starting a second runner over one slot.
   */
  async run(key: TKey, text: string): Promise<TurnResult> {
    if (this.active !== null || this.processing.has(key))
      throw new TurnBusyError();
    const generation = this.generation;
    this.processing.add(key);
    this.active = key;
    try {
      return await this.runner.run(key, text);
    } finally {
      // Ownership-aware: a dispose (and possible same-key reuse) while
      // this turn was in flight already reset the slot state; only the
      // generation that still owns it may release and wake waiters.
      if (generation === this.generation) {
        this.processing.delete(key);
        if (this.active === key) this.active = null;
        // Messages queued behind this direct turn drain before other keys'
        // waiters get the slot.
        if (this.queues.get(key)?.length) void this.drain(key);
        this.retryWaiting();
      }
    }
  }

  /** Feed a daemon `stream/event` notification into the correlation state. */
  handleStreamEvent(params: unknown): void {
    if (!isOwnStreamEvent(params, this.ownClientId)) return;
    this.runner.handleStreamEvent(params);
  }

  dispose(): void {
    this.generation++;
    if (this.retryTimer != null) {
      this.timers.clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    this.runner.dispose();
    this.active = null;
    this.queues.clear();
    this.waiting.clear();
    this.processing.clear();
  }

  private async drain(key: TKey): Promise<void> {
    if (this.processing.has(key)) return;
    const generation = this.generation;
    this.processing.add(key);
    try {
      while (this.queues.get(key)?.length) {
        // A dispose during the previous turn's hook abandons this loop:
        // the reused session's queue is not ours to drain here.
        if (generation !== this.generation) return;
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
          await this.runner.run(key, text);
        } catch (err) {
          // Queue mode has no caller to reject into: route the failure to
          // the gateway hook (or the log) instead of an unhandled rejection.
          const error = err as Error;
          if (this.opts.onTurnError) this.opts.onTurnError(key, error);
          else log.error(`turn failed (key=${String(key)}): ${error.message}`);
        }
      }
    } finally {
      // Generation-guarded like run(): after dispose+reuse this stale
      // drain owns nothing — clearing by key would free the new turn.
      if (generation === this.generation) {
        this.processing.delete(key);
        // Only the turn that actually held the slot may release it and wake
        // the waiting set; a parked drain must not recurse into retryWaiting.
        if (this.active === key) {
          this.active = null;
          this.retryWaiting();
        }
        // An enqueue racing the final empty-check must not strand its message.
        // Once empty, release the per-key queue entry so a long-running
        // gateway does not retain every chat/phone key forever; a later
        // submit() recreates the queue (and its own drain) on demand.
        if (this.active === null && this.queues.get(key)?.length) {
          void this.drain(key);
        } else if (!this.queues.get(key)?.length) {
          this.queues.delete(key);
        }
      }
    }
  }

  private retryWaiting(): void {
    if (this.waiting.size === 0) return;
    const waiters = [...this.waiting];
    this.waiting.clear();
    for (const key of waiters) void this.drain(key);
  }
}

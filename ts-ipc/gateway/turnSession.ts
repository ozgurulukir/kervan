/**
 * Shared turn-session protocol for chat gateways. Owns the single active-turn
 * slot, bounded per-key queues, waiting-set retry, submit→terminal correlation,
 * the RPC-response backstop, and an optional watchdog. Gateways supply
 * `submit(text, key)` and transport hooks; concurrency state lives here.
 */

import { isOwnStreamEvent } from "./streamOwnership.js";
import { retryDelayMs } from "./sessionManager.js";

export interface TurnEvent {
  type: string;
  content?: string;
  message?: string;
  [field: string]: unknown;
}

/** How a turn stopped waiting for its terminal event. */
export type TurnSettleReason =
  "terminal" | "backstop" | "watchdog" | "rpc_error";
const LOST_TURN_MESSAGE =
  "Turn response was lost (timed out waiting for the daemon response) — please retry.";

export interface TurnResult {
  text: string;
  error?: Error;
  reason: TurnSettleReason;
}

export class TurnBusyError extends Error {
  constructor() {
    super("Daemon busy — another request is in flight");
    this.name = "TurnBusyError";
  }
}

export interface TurnSessionTimers {
  setTimeout(fn: () => void, ms: number): { unref?(): void };
  clearTimeout(handle: unknown): void;
}

const DEFAULT_TIMERS: TurnSessionTimers = {
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (handle) =>
    clearTimeout(handle as ReturnType<typeof setTimeout>),
};

export interface TurnSessionOptions<TKey> {
  /** Send a prompt to the daemon. A rejection releases the slot (backstop). */
  submit: (text: string, key: TKey) => Promise<unknown>;
  /** Max queued messages per key. Default 5. */
  maxQueueLength?: number;
  /** Watchdog delay in ms; 0 disables it. Mutable at runtime. Default 0. */
  watchdogMs?: number;
  /** Backoff base/cap for client_id_changed waiting-set retries. */
  retryBaseMs?: number;
  retryMaxMs?: number;
  /** This connection's client id (null = legacy accept-all daemon). */
  ownClientId?: number | null;
  /** Called for each own stream event while a turn is pending. */
  onEvent?: (key: TKey, event: TurnEvent, accumulated: string) => void;
  /** Called when the watchdog releases a wedged turn (e.g. send abort). */
  onWatchdog?: (key: TKey) => void;
  /** Called when a key is parked because another key holds the slot. */
  onBusy?: (key: TKey) => void;
  timers?: TurnSessionTimers;
}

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
    const { retryBaseMs, retryMaxMs } = this.opts;
    const delay = retryDelayMs(++this.retryCount, retryBaseMs, retryMaxMs);
    this.timers.setTimeout(() => {
      this.retryCount = 0;
      this.retryWaiting();
    }, delay);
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

  /** Direct turn for gateways that reject while busy (no queue). */
  async run(key: TKey, text: string): Promise<TurnResult> {
    if (this.active !== null) throw new TurnBusyError();
    this.active = key;
    try {
      return await this.runTurn(key, text);
    } finally {
      this.active = null;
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
    const key = this.active;
    if (key === null) return;

    this.opts.onEvent?.(key, event, pending.accumulated);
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
    if (this.pending?.watchdog != null) {
      this.timers.clearTimeout(this.pending.watchdog);
    }
    this.pending = null;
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
        await this.runTurn(key, text);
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
      .then(() => {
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

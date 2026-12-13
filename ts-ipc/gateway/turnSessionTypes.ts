/**
 * Public types for the shared turn-session protocol (`turnSession.ts`):
 * results, the busy error, the timer seam and the session options.
 */

export interface TurnEvent {
  type: string;
  content?: string;
  message?: string;
  [field: string]: unknown;
}

/** How a turn stopped waiting for its terminal event. */
export type TurnSettleReason =
  "terminal" | "backstop" | "watchdog" | "rpc_error" | "disposed";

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

/**
 * Largest delay Node's `setTimeout` accepts without clamping to ~1 ms
 * (with a `TimeoutOverflowWarning`). Timeout options above this are
 * clamped to it instead of silently expiring immediately (#1051).
 */
export const MAX_TIMEOUT_MS = 2_147_483_647;

export const DEFAULT_TIMERS: TurnSessionTimers = {
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (handle) =>
    clearTimeout(handle as ReturnType<typeof setTimeout>),
};

export interface TurnSessionOptions<TKey> {
  /** Send a prompt to the daemon. A rejection releases the slot (backstop). */
  submit: (text: string, key: TKey) => Promise<unknown>;
  /** Max queued messages per key. Default 5. */
  maxQueueLength?: number;
  /** Watchdog delay in ms; 0 disables it. Mutable at runtime. Default 0.
   *  Non-positive or non-finite values (negative, NaN, ±Infinity)
   *  disable it; finite oversize values clamp to `MAX_TIMEOUT_MS` —
   *  raw values would otherwise reach `setTimeout` and clamp to ~1 ms,
   *  settling a live turn (#1072). */
  watchdogMs?: number;
  /** Backoff base/cap for client_id_changed waiting-set retries. */
  retryBaseMs?: number;
  retryMaxMs?: number;
  /** This connection's client id (null = legacy accept-all daemon). */
  ownClientId?: number | null;
  /**
   * Called for each own stream event while a turn is pending. For
   * `assistant_chunk` the accumulated text excludes this chunk (the chunk's
   * own text is in `event.content`).
   */
  onEvent?: (key: TKey, event: TurnEvent, accumulated: string) => void;
  /**
   * Awaited once per turn after it settles (any reason) and before
   * `run()` resolves/throws and before the slot is released — so a
   * gateway can send its final answer before the next turn starts
   * (#959; Telegram's send-before-settle ordering). The turn is already
   * settled when this runs: no watchdog covers the hook by default, so
   * it must bound its own I/O (a hook that never resolves wedges the
   * slot until `dispose()` abandons the wait — the caller then unblocks
   * with its original result/error, and the hook promise runs on
   * unobserved). Set `settleHookTimeoutMs` for an opt-in bound instead.
   * The slot is still held while the hook runs: a re-entrant `run()`
   * rejects `TurnBusyError` immediately, and awaiting the *completion*
   * of a later turn from inside the hook deadlocks by construction —
   * do neither. The hook receives a copy of the result (mutating it
   * cannot affect the caller's outcome; the `error` object is shared).
   * A rejection is logged (with key and reason) and swallowed; the
   * original result/error (including `turnReason`) is preserved. Not
   * called when `run()` is rejected with `TurnBusyError` before starting.
   */
  onSettled?: (key: TKey, result: TurnResult) => Promise<void>;
  /**
   * Opt-in bound on every `onSettled` wait, in ms (mirrors
   * `probeTimeoutMs`). Default unset/0 = unbounded (back-compat: the
   * only bound is then per-gateway discipline plus `dispose()`);
   * non-finite values (NaN/Infinity) also mean unbounded; finite
   * values above `MAX_TIMEOUT_MS` are clamped to it (#1051). Note the
   * `0` divergence: `probeTimeoutMs: 0` instead times out
   * immediately — the two options' `0` meanings differ.
   * On expiry the wait is abandoned — `run()` unblocks with the turn's
   * original result/error (including `turnReason`), the slot is
   * released, and the timeout is logged with key and reason — but the
   * hook promise itself keeps running unobserved, so a gateway whose
   * hook sends concurrently with the next turn must also bail
   * cooperatively (check a flag between sends). A hook that settles
   * before the bound has its timer cleared; a hook rejection before
   * the bound is logged and swallowed exactly as without a bound.
   */
  settleHookTimeoutMs?: number;
  /** Called when the watchdog releases a wedged turn (e.g. send abort). */
  onWatchdog?: (key: TKey) => void;
  /** Asked at each idle deadline; `true` re-arms instead of settling a live turn. */
  isTurnBusy?: () => Promise<boolean>;
  /** AUTHORITATIVE bound on every `isTurnBusy` call; a timeout counts as not busy.
   *  Default 5000. Transport-level timeouts are only a hint (see §4.4).
   *  `0` times out immediately — unlike `settleHookTimeoutMs`, whose
   *  `0` means unbounded. Non-finite values (NaN/±Infinity) and
   *  negative finite values fall back to the 5000 default — raw values
   *  would reach `setTimeout` and clamp to ~1 ms, instantly counting
   *  every probe as not busy (#1051, #1072).
   *  Finite values above `MAX_TIMEOUT_MS` are clamped to it. */
  probeTimeoutMs?: number;
  /** Called when a key is parked because another key holds the slot. */
  onBusy?: (key: TKey) => void;
  /**
   * A queued turn failed in queue mode (`submit()`), which has no caller to
   * reject into. Defaults to logging the error so it is never swallowed.
   */
  onTurnError?: (key: TKey, error: Error) => void;
  /**
   * Await any queued `stream/event` notifications before the RPC-response
   * backstop declares the turn lost (e.g. `client.flushNotifications("stream/event")`).
   */
  flushNotifications?: () => Promise<void>;
  timers?: TurnSessionTimers;
}

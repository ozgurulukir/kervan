/**
 * Awaited `onSettled` hook wait for the shared turn-session protocol
 * (#959): abandoned by `dispose()` and — when `settleHookTimeoutMs > 0`
 * — by the opt-in bound (mirrors the runner's `probe`). Split out of
 * `turnRunner.ts` so that file stays under the length cap.
 */

import { createLogger } from "../logger.js";
import {
  MAX_TIMEOUT_MS,
  type TurnResult,
  type TurnSessionTimers,
} from "./turnSessionTypes.js";

// Keep the original category so log output is unchanged by the split.
const log = createLogger("turnSession");

type SettleTimerHandle = ReturnType<TurnSessionTimers["setTimeout"]>;

/**
 * Await the `onSettled` hook. A timeout logs and returns normally so
 * the turn's original result/error is preserved; the hook promise
 * keeps running unobserved (the race holds handlers on it, so a late
 * rejection is absorbed, never unhandled). A hook rejection before
 * the bound (or with no bound set) propagates to the caller's
 * log-and-swallow. Non-positive or non-finite bounds (0, negative,
 * NaN, Infinity) mean unbounded — raw NaN/Infinity would otherwise
 * reach `setTimeout` and clamp to ~1ms in Node.
 */
export async function awaitSettledHook<TKey>(
  hook: (key: TKey, result: TurnResult) => Promise<void>,
  settleHookTimeoutMs: number | undefined,
  timers: TurnSessionTimers,
  key: TKey,
  result: TurnResult,
  abandoned: Promise<void>,
): Promise<void> {
  const hookPromise = hook(key, { ...result });
  const requested = settleHookTimeoutMs ?? 0;
  if (!(requested > 0) || !Number.isFinite(requested)) {
    await Promise.race([hookPromise, abandoned]);
    return;
  }
  // Finite oversize values clamp instead of reaching `setTimeout`,
  // which would clamp them to ~1 ms and abandon every hook instantly
  // (#1051 residual from #1050).
  const timeoutMs = Math.min(requested, MAX_TIMEOUT_MS);
  // Local bound: a stale timer from an earlier turn cannot fire into
  // this wait (the handle is cleared in `finally`).
  const timer: { handle?: SettleTimerHandle } = {};
  const timedOut = new Promise<"timeout">((resolve) => {
    timer.handle = timers.setTimeout(() => resolve("timeout"), timeoutMs);
  });
  try {
    const winner = await Promise.race([
      hookPromise.then(() => "hook" as const),
      abandoned.then(() => "abandoned" as const),
      timedOut,
    ]);
    if (winner === "timeout") {
      log.error(
        `onSettled hook timed out after ${timeoutMs}ms (key=${String(key)}, reason=${result.reason}); abandoning the wait — the hook promise runs on unobserved`,
      );
    }
  } finally {
    if (timer.handle) timers.clearTimeout(timer.handle);
  }
}

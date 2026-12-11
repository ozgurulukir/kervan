/**
 * Awaited `onSettled` hook wait for the shared turn-session protocol
 * (#959): abandoned by `dispose()` and — when `settleHookTimeoutMs > 0`
 * — by the opt-in bound (mirrors the runner's `probe`). Split out of
 * `turnRunner.ts` so that file stays under the length cap.
 */

import { createLogger } from "../logger.js";
import type {
  TurnResult,
  TurnSessionOptions,
  TurnSessionTimers,
} from "./turnSessionTypes.js";

// Keep the original category so log output is unchanged by the split.
const log = createLogger("turnSession");

type WatchdogHandle = ReturnType<TurnSessionTimers["setTimeout"]>;

/**
 * Await the `onSettled` hook. A timeout logs and returns normally so
 * the turn's original result/error is preserved; the hook promise
 * keeps running unobserved (the race holds handlers on it, so a late
 * rejection is absorbed, never unhandled). A hook rejection before
 * the bound (or with no bound set) propagates to the caller's
 * log-and-swallow.
 */
export async function awaitSettledHook<TKey>(
  opts: TurnSessionOptions<TKey>,
  timers: TurnSessionTimers,
  key: TKey,
  result: TurnResult,
  abandoned: Promise<void>,
): Promise<void> {
  const hook = opts.onSettled!(key, { ...result });
  const timeoutMs = opts.settleHookTimeoutMs ?? 0;
  if (timeoutMs <= 0) {
    await Promise.race([hook, abandoned]);
    return;
  }
  // Local bound: a stale timer from an earlier turn cannot fire into
  // this wait (the handle is cleared in `finally`).
  const timer: { handle?: WatchdogHandle } = {};
  const timedOut = new Promise<"timeout">((resolve) => {
    timer.handle = timers.setTimeout(() => resolve("timeout"), timeoutMs);
  });
  try {
    const winner = await Promise.race([
      hook.then(() => "hook" as const),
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

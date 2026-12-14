/**
 * The `processQueue` catch decision for a failed `TurnSession.run()`
 * (#1076), extracted so the single-terminal-notice behavior has a
 * behavioral unit test instead of static wiring assertions.
 *
 * Exactly one action fires per failed turn:
 * - `requeue`: the run never started (`TurnBusyError`) — the message
 *   goes back on the chat queue and the chat parks until the slot
 *   frees.
 * - `suppress`: no second notice is needed — terminal errors got the
 *   coded ❌ line from `onTurnSettled`, watchdog settles silently
 *   (this gateway registers no `onWatchdog`), and a backstop settle
 *   whose accumulated answer was delivered must not be followed by a
 *   contradictory "please retry" ❌ line (#1076).
 * - `busy-notice`: the daemon refused with session-busy.
 * - `error-notice`: everything else gets one ❌ line.
 */
export type TurnErrorAction =
  "requeue" | "suppress" | "busy-notice" | "error-notice";

export interface TurnErrorInput {
  /** `run()` rejected with `TurnBusyError` before starting. */
  isBusyError: boolean;
  /** The runner's settle reason carried on the rejection, if any. */
  turnReason: string | undefined;
  /** `onTurnSettled` already delivered the backstop text to the user. */
  backstopDelivered: boolean;
  /** Daemon session-busy refusal (code `-32001` or busy prose). */
  sessionBusy: boolean;
}

export function decideTurnError(input: TurnErrorInput): TurnErrorAction {
  if (input.isBusyError) return "requeue";
  if (
    input.turnReason === "terminal" ||
    input.turnReason === "watchdog" ||
    input.backstopDelivered
  ) {
    return "suppress";
  }
  if (input.sessionBusy) return "busy-notice";
  return "error-notice";
}

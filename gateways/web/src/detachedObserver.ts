/**
 * The detached observer's cap (#651, re-keyed in #741).
 *
 * A socket that closes mid-turn must NOT tear its IPC connection down: the daemon
 * drops a run whose writer is gone, so staying attached is what lets the run
 * finish and its outcome be recorded for the tab that reattaches. A tab that
 * reattached onto that run is listening on the session record's sinks, not on this
 * socket, so the cap has to settle it there — under the key the run began with,
 * because a frame broadcast under any other key reaches no sink and the tab stays
 * busy forever (that is exactly how the first cut of #741 shipped).
 *
 * Ten minutes is the same horizon as the orphan watch: past it the gateway cannot
 * claim to know anything about the run.
 */
import type { SessionTurnRegistry } from "./sessionTurns.js";

/** The terminal a reattached tab receives when the gateway gives up. */
export const DETACHED_CAP_CODE = "detached_turn_cap";

export interface DetachedCapDeps {
  /**
   * The key the run in flight here BEGAN under, captured when the cap is armed.
   * A getter would read whatever `runKey` holds when the timer fires, which is
   * only accidentally the same thing (#741 review).
   */
  key: string;
  /** Where a reattached tab is listening. */
  turns: Pick<SessionTurnRegistry, "broadcast" | "releaseSinks">;
  /** Stop observing: this connection is no longer needed. */
  release: () => void;
  /** Session label for the log line. */
  session: string;
  warn: (message: string) => void;
}

/**
 * Arm the cap. Returns the timer so the caller can `unref()` it and clear it when
 * the run settles or the daemon goes away first.
 */
export function armDetachedCap(
  deps: DetachedCapDeps,
  capMs: number,
): ReturnType<typeof setTimeout> {
  return setTimeout(() => {
    deps.warn(
      `[web] detached turn cap elapsed (session=${deps.session}); releasing IPC`,
    );
    deps.turns.broadcast(
      deps.key,
      JSON.stringify({
        type: "stream",
        data: {
          type: "error",
          code: DETACHED_CAP_CODE,
          message:
            "The gateway stopped observing this turn (10m cap); its final state is unknown.",
        },
      }),
    );
    deps.turns.releaseSinks(deps.key);
    deps.release();
  }, capMs);
}

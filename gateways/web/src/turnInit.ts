/**
 * The turn half of a socket's init handshake (#651, #741).
 *
 * `turn_active`/`turn_outcome` are what the browser reconciles its busy flag
 * against, and they must be both truthful and immediately followed by the init
 * frame: a stream notification that lands between the reconcile and the tap
 * would be lost. So this module is synchronous by construction — the caller
 * awaits the daemon probe first, then calls `resolveTurnInit` and sends the init
 * reply without yielding in between.
 *
 * Truthfulness has two halves:
 * - A session this process has served before is answered from its record.
 * - A session it has never seen (a gateway restarted mid-turn) has no record to
 *   answer from, and an empty one would report the run as finished while the
 *   daemon still holds its submitter lock. The daemon's answer decides instead;
 *   when even that is unavailable the field is omitted, which the browser reads
 *   as "unknown, keep my own guess".
 */

import type { SessionTurnRegistry, TurnOutcome } from "./sessionTurns.js";
import { watchOrphanTurn } from "./orphanTurn.js";

export interface TurnInitDeps {
  turns: SessionTurnRegistry;
  sessionId: string;
  /** The daemon probe, already awaited by the caller (see the module note). */
  daemonBusy: boolean | null;
  /** Deliver a tapped or synthesized stream frame to the tab. */
  send: (frame: string) => void;
  /** False once the tab is gone. */
  isLive: () => boolean;
  /** Re-ask the daemon (used by the orphan watch). */
  probe: () => Promise<boolean | null>;
  warn: (message: string) => void;
}

export interface TurnInit {
  /** `undefined` = unknown: omit the field, let the browser keep its guess. */
  active: boolean | undefined;
  outcome: TurnOutcome | null;
  /** Release the tap and stop any orphan watch. */
  stop: () => void;
}

export function resolveTurnInit(deps: TurnInitDeps): TurnInit {
  const view = deps.turns.attachView(deps.sessionId);
  // `known` means "this process has served the session", so its dispatch
  // bookkeeping is the freshest thing available and wins. It is not a claim
  // about runs it never dispatched — a busy turn started by another surface on
  // the same session is the client's `-32001` path to discover, not an
  // init-time guess. No record at all means there is nothing to go on, and the
  // daemon answers.
  const active = view.known ? view.active : (deps.daemonBusy ?? undefined);
  let stop = () => {};
  if (view.known && view.active) {
    stop = deps.turns.subscribe(deps.sessionId, deps.send);
  }
  if (!view.known && active === true) {
    // Nothing here owns the run's stream: the connection that started it died
    // with the previous process, so its terminal will never arrive. Watch the
    // daemon instead and synthesize one, or the tab stays busy and deaf.
    deps.warn(
      `[web] reattached onto a run this process never saw (session=${deps.sessionId}); watching the daemon for its end`,
    );
    stop = watchOrphanTurn({
      poll: deps.probe,
      send: deps.send,
      isLive: deps.isLive,
    });
  }
  return { active, outcome: view.outcome, stop };
}

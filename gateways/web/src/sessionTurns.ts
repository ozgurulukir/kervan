/**
 * Per-shared-session turn state that outlives websocket connections (#651).
 *
 * The browser's busy flag is client-only (`queryStartTime` restored from
 * memory on every render) and the only things that ever cleared it were the
 * turn's terminal stream events or the explicit stop path — none of which can
 * reach a tab whose socket dropped mid-turn. The gateway therefore keeps the
 * authoritative record and reports it in the init reply:
 *
 * - `submit` / `compact` / form dispatch mark a run in flight (`begin`).
 * - The tab's own terminal `result` / `error` stream event settles it
 *   (`recordTerminal`). When the owning tab is gone, the outcome survives so
 *   the *next* init is authoritative instead of the client's stale guess.
 * - A socket that closes mid-turn does NOT tear down its IPC connection (the
 *   server keeps it as a detached observer, see server.ts): the daemon drops
 *   a run whose writer is gone, so staying attached is what lets the run
 *   finish and its outcome be recorded at all.
 * - A tab that (re)attaches while a run is live (`attachView().active`)
 *   subscribes to the run's stream: its own IPC client never sees the run
 *   (foreign ownership stamp), so the originating connection taps frames out
 *   to it and the tapped terminal clears the tab's busy state naturally.
 */

export type TurnOutcome = "result" | "error";

/** The terminal stream event types, or null for everything else. */
export function terminalStreamType(type: unknown): TurnOutcome | null {
  return type === "result" || type === "error" ? type : null;
}

/** Server view handed to a tab attaching to a session. */
export interface TurnAttachView {
  /**
   * A run THIS gateway dispatched is in flight. It is the only claim the
   * registry can make without help: a record that exists but has nothing
   * pending — because the submit was refused, or because the run was someone
   * else's — says nothing about the daemon's submitter lock, which is why the
   * caller asks the daemon in that case (#741).
   */
  active: boolean;
  /**
   * How the last run ended while no tab was attached. Consumed by the
   * read: a later attach no longer sees it.
   */
  outcome: TurnOutcome | null;
}

/** Sink for a live run's pre-serialized stream frames (a ws.send wrapper). */
export type TurnStreamSink = (frame: string) => void;

interface TurnRecord {
  /** In-flight submit/compact/form dispatches for the session. */
  pending: number;
  /** Terminal outcome recorded while detached; consumed on attach. */
  outcome: TurnOutcome | null;
  /** Extra sinks receiving the live run's stream (reattached tabs). */
  sinks: Set<TurnStreamSink>;
}

export class SessionTurnRegistry {
  /**
   * Keyed by the daemon's `session_id` (see `server.ts`). Bounded, not leaked:
   * the daemon only mints a session per cwd within the gateway's allowed roots
   * (or the single `home`), so the map grows with the operator's project count,
   * never with requests.
   */
  private records = new Map<string, TurnRecord>();

  private record(sessionId: string): TurnRecord {
    let r = this.records.get(sessionId);
    if (!r) {
      r = { pending: 0, outcome: null, sinks: new Set() };
      this.records.set(sessionId, r);
    }
    return r;
  }

  /** Mark a run in flight. A newer run supersedes an unreported outcome. */
  begin(sessionId: string): void {
    const r = this.record(sessionId);
    r.pending++;
    r.outcome = null;
  }

  /**
   * Mark a dispatch settled — call from its `finally` block. When the last
   * dispatch drains, the run is over: its stream taps are released, so a
   * LATER run (another tab's submit) never leaks into a tab that attached
   * for the previous one.
   */
  end(sessionId: string): void {
    const r = this.records.get(sessionId);
    if (!r || r.pending <= 0) return;
    r.pending--;
    if (r.pending === 0) r.sinks.clear();
  }

  /** Drop every stream tap for a session (the observer gave up). */
  releaseSinks(sessionId: string): void {
    this.records.get(sessionId)?.sinks.clear();
  }

  /**
   * The run's terminal stream event was observed. When the owning tab is
   * gone (detached observer) the outcome must survive for the next init;
   * when the tab sees the event itself, any carried outcome is stale.
   * Only called for events that settle THIS connection's own dispatch —
   * the caller guards with its pending-turn check.
   */
  recordTerminal(
    sessionId: string,
    outcome: TurnOutcome,
    detached: boolean,
  ): void {
    this.record(sessionId).outcome = detached ? outcome : null;
  }

  /**
   * Server view for a tab (re)attaching to the session. The carried
   * outcome is consumed by the read: exactly one attach learns how the
   * detached run ended.
   */
  attachView(sessionId: string): TurnAttachView {
    // Never create the record here: creating it would invent an "idle" answer
    // for a session this process has never served.
    const r = this.records.get(sessionId);
    if (!r) return { active: false, outcome: null };
    const view = { active: r.pending > 0, outcome: r.outcome };
    r.outcome = null;
    return view;
  }

  /**
   * Is a run this gateway dispatched in flight? A non-consuming read, for the
   * caller that must decide *before* attaching whether the daemon has to be
   * asked (#741).
   */
  isActive(sessionId: string): boolean {
    return (this.records.get(sessionId)?.pending ?? 0) > 0;
  }

  /**
   * Subscribe an extra sink to the session's live run stream (a tab that
   * attached while a run streams on another connection). The owning
   * connection sends to its own socket directly and never subscribes, so
   * no frame is duplicated. The tap lives until the run it attached for
   * settles (dispatches drain) or the observer gives up. Returns the
   * unsubscribe.
   */
  subscribe(sessionId: string, sink: TurnStreamSink): () => void {
    const r = this.record(sessionId);
    r.sinks.add(sink);
    return () => {
      r.sinks.delete(sink);
    };
  }

  /** Forward a frame to every subscribed sink (reattached tabs). */
  broadcast(sessionId: string, frame: string): void {
    const r = this.records.get(sessionId);
    if (!r) return;
    for (const sink of r.sinks) sink(frame);
  }
}

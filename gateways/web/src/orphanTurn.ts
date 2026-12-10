/**
 * Orphan-turn watch (#741).
 *
 * A gateway that restarts mid-turn comes back with an empty turn registry and
 * no owner connection: the run is still going in the daemon, but nothing here
 * is streaming it, so its terminal event will never arrive. A tab that
 * reattaches is told the truth — busy — by the daemon's own submitter lock
 * (`session.info.turn_busy`), and would then stay busy forever: the run ends
 * somewhere the gateway cannot see.
 *
 * So the gateway watches the daemon instead of the stream, and when the daemon
 * reports the turn over it synthesizes the terminal the tab is waiting for, in
 * the same frame shape the detached-observer cap already uses. Bounded by the
 * same cap: a wedged daemon must not leave the tab busy indefinitely.
 */

import { JSONRPC_SESSION_BUSY, type SessionInfoResult } from "kervan-ipc";

/**
 * The only `IpcClient` surface this module needs — keyed to the one
 * method it calls (#1014), so the result needs no hand-written cast.
 * The runtime `typeof` guards in `daemonTurnState` stay: an older
 * daemon's `{}`/`null` answer is still possible on the wire.
 */
export interface TurnBusyClient {
  request(
    method: "session.info",
    params?: void,
    timeoutMs?: number,
  ): Promise<SessionInfoResult | null>;
}

/**
 * The daemon's own answer about a session: whether a turn is in flight, and the
 * identity it keys that session by. `busy: null` means "could not ask" — an
 * older daemon without `turn_busy`, or a dead socket — and must never be read as
 * idle: unknown is not the same answer as false (#741). `sessionId` is what the
 * gateway's turn registry is keyed by, because a cwd is only a guess at it — the
 * daemon keys `home` without a cwd at all, and a `/projects` switch moves the
 * connection to another session mid-life.
 */
export interface DaemonTurnState {
  busy: boolean | null;
  sessionId: string | null;
}

/**
 * Ask the daemon. A probe that lands late is worse than useless — it would hold
 * the whole `init` frame — so the timeout is the caller's to set. `null` covers
 * a dead socket, a timeout, and a daemon that predates the field.
 */
export async function daemonTurnState(
  client: TurnBusyClient,
  timeoutMs?: number,
): Promise<DaemonTurnState> {
  try {
    const info = await client.request("session.info", undefined, timeoutMs);
    return {
      busy: typeof info?.turn_busy === "boolean" ? info.turn_busy : null,
      sessionId:
        typeof info?.session_id === "string" && info.session_id
          ? info.session_id
          : null,
    };
  } catch {
    return { busy: null, sessionId: null };
  }
}

/**
 * Is this error the daemon's one-submitter refusal? The code is the protocol
 * (`JSONRPC_SESSION_BUSY`, -32001); the prose is only a fallback for a reworded
 * upstream, because a refusal misread as a failure would leave the tab unlocked
 * and be eaten again.
 */
export function isBusyRefusal(err: unknown): boolean {
  const code = (err as { code?: unknown } | null)?.code;
  const detail = err instanceof Error ? err.message : String(err);
  return code === JSONRPC_SESSION_BUSY || /session busy/i.test(detail);
}

/** The frames a settle watch sends; the wording belongs to the caller's case. */
export interface SettleMessages {
  lostCode: string;
  lostMessage: string;
  capCode: string;
  capMessage: string;
}

/**
 * A turned-away tab believes a turn is running and nothing on its own socket
 * will ever tell it otherwise (#741 review): its refusal carried no stream of
 * its own. Same watch, different words.
 */
export const BUSY_SETTLE_MESSAGES: SettleMessages = {
  lostCode: "turn_over",
  lostMessage:
    "The turn that was blocking this session is over \u2014 you can send now.",
  capCode: "turn_over_cap",
  capMessage:
    "The gateway stopped watching the turn that was blocking this session; send again to retry.",
};

export interface OrphanTurnWatchDeps extends Partial<SettleMessages> {
  /** Ask the daemon whether a turn is in flight; `null` when it cannot be asked. */
  poll: () => Promise<boolean | null>;
  /** Deliver the synthesized terminal frame (already JSON). */
  send: (frame: string) => void;
  /** False once the tab is gone: stop polling. */
  isLive: () => boolean;
  /** Poll period; defaults to `ORPHAN_POLL_MS`. */
  intervalMs?: number;
  /** Give-up horizon; defaults to `ORPHAN_CAP_MS`. */
  capMs?: number;
  /** Injected clock (tests). */
  now?: () => number;
}

/** One extra `session.info` round trip every two seconds, per orphaned tab. */
const ORPHAN_POLL_MS = 2_000;
/** Same horizon as the detached observer's cap: past this we cannot know. */
const ORPHAN_CAP_MS = 10 * 60_000;

/** The terminal a tab receives when its run outlived the gateway's knowledge. */
export function orphanTerminal(message: string, code: string): string {
  return JSON.stringify({
    type: "stream",
    data: { type: "error", code, message },
  });
}

/**
 * Start watching. Returns the stop function (call it when the socket closes).
 */
export function watchOrphanTurn(deps: OrphanTurnWatchDeps): () => void {
  const intervalMs = deps.intervalMs ?? ORPHAN_POLL_MS;
  const capMs = deps.capMs ?? ORPHAN_CAP_MS;
  const now = deps.now ?? Date.now;
  const startedAt = now();
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | null = null;

  function stop(): void {
    stopped = true;
    if (timer) clearTimeout(timer);
    timer = null;
  }

  const lost: SettleMessages = {
    lostCode: deps.lostCode ?? "orphan_turn_lost",
    lostMessage:
      deps.lostMessage ??
      "The turn finished while the gateway was restarting; its output was not observed.",
    capCode: deps.capCode ?? "orphan_turn_cap",
    capMessage:
      deps.capMessage ??
      "The gateway lost this turn when it restarted and has stopped watching it.",
  };

  function settle(code: string, message: string): void {
    if (stopped) return;
    stop();
    deps.send(orphanTerminal(message, code));
  }

  async function tick(): Promise<void> {
    if (stopped) return;
    if (!deps.isLive()) return stop();
    if (now() - startedAt >= capMs) {
      return settle(lost.capCode, lost.capMessage);
    }
    let busy: boolean | null = null;
    try {
      busy = await deps.poll();
    } catch {
      busy = null; // cannot ask: keep watching until the cap
    }
    if (stopped) return;
    if (busy === false) {
      return settle(lost.lostCode, lost.lostMessage);
    }
    timer = setTimeout(() => void tick(), intervalMs);
    timer.unref?.();
  }

  timer = setTimeout(() => void tick(), intervalMs);
  timer.unref?.();
  return stop;
}

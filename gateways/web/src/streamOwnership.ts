/**
 * Ownership gate for shared-session `stream/event` notifications.
 *
 * Port of the proven telegram-gateway pattern (PR #70): a shared-session
 * daemon fans every run's stream to ALL connected IPC clients. The web
 * gateway opens one IPC client per browser tab, so each tab has its own
 * shared-session client id — this predicate decides which events belong to
 * THIS connection: a tab's own turn is stamped with its id, foreign-tab
 * turns carry a different id, and background runs (cron/wake/team) are
 * untagged.
 */

/**
 * True when the event may be processed by this connection.
 *
 * `ownClientId === null` means a legacy daemon that never assigned an id in
 * the initialize handshake: keep the old accept-all behavior. Otherwise an
 * event is ours only when it is stamped with this connection's id — foreign
 * and untagged events are dropped so other runs never reach the tab.
 */
export function isOwnStreamEvent(
  params: unknown,
  ownClientId: number | null,
): boolean {
  if (!params || typeof params !== "object") return false;
  if (ownClientId === null) return true;
  return (params as { client_id?: unknown }).client_id === ownClientId;
}

/**
 * Response guard for terminal stream events (`result` / `error`).
 *
 * Mirrors telegram's pending-resolver check: a terminal event must only be
 * forwarded into a tab that actually has a run in flight (started by its own
 * submit or compact RPC). A late/foreign terminal event would otherwise reset
 * the tab's streaming state mid-turn. Active only while the ownership gate is
 * enforcing (own id known); on a legacy daemon the accept-all fallback also
 * keeps the old unconditional terminal forwarding.
 *
 * DAEMON INVARIANT this guard relies on (do not reorder in the daemon):
 * The daemon writes the terminal stream event to the submitting connection
 * BEFORE the submitMessage/compact RPC response on the same ordered socket
 * (baoclaw-core/src/shared_client/session.rs: terminal direct-write :125
 * precedes send_response :173/:184). Therefore the pending-turn count is
 * still positive when our own terminal arrives; RPC responses cannot be
 * wedged by notification drops (id-keyed pendingRequests, ts-ipc/client.ts).
 */
export function mayForwardTerminalEvent(
  params: unknown,
  ownClientId: number | null,
  hasPendingTurn: boolean,
): boolean {
  if (ownClientId === null) return true;
  if (hasPendingTurn) return true;
  const type = (params as { type?: unknown } | null | undefined)?.type;
  return type !== "result" && type !== "error";
}

/**
 * In-flight turn counter for one connection's submit/compact RPCs.
 *
 * The two RPC lifetimes can overlap: the ws message handler is async, and a
 * second action (the toolbar compact button, a SmartUI send) settles
 * immediately when the daemon rejects it as "session busy". A boolean flag
 * cleared by the first `finally` would deactivate the terminal guard while
 * the surviving run is still streaming — wedging the tab, whose busy state
 * clears only on its own terminal event; a counter stays active until the
 * last RPC settles.
 */
export interface PendingTurnTracker {
  /** Mark an RPC (submit/compact) as in flight. */
  begin(): void;
  /** Mark a settled RPC — call from its `finally` block. */
  end(): void;
  /** True while any RPC of this connection is still in flight. */
  hasPending(): boolean;
}

export function createPendingTurnTracker(): PendingTurnTracker {
  let count = 0;
  return {
    begin: () => {
      count++;
    },
    end: () => {
      count--;
    },
    hasPending: () => count > 0,
  };
}

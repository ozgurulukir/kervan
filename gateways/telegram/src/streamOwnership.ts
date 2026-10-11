/**
 * Ownership gate for shared-session `stream/event` notifications.
 *
 * A shared-session daemon fans every run's stream to ALL connected IPC
 * clients. This predicate decides which events belong to THIS connection:
 * a client's own turn is stamped with its id, foreign IPC-client turns
 * carry a different id, and background runs (cron/wake/team) are untagged.
 */

/**
 * True when the event may be processed by this connection.
 *
 * `ownClientId === null` means a legacy daemon that never assigned an id in
 * the initialize handshake: keep the old accept-all behavior. Otherwise an
 * event is ours only when it is stamped with this connection's id — foreign
 * and untagged events are dropped so other runs never reach the accumulator.
 */
export function isOwnStreamEvent(
  params: unknown,
  ownClientId: number | null,
): boolean {
  if (!params || typeof params !== "object") return false;
  if (ownClientId === null) return true;
  return (params as { client_id?: unknown }).client_id === ownClientId;
}

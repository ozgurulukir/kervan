/**
 * Seen-mail correlation tracking for the activity feed (#1344).
 * Bounded FIFO set so the `mailbox.delivered` host-refresh hook never
 * grows without limit across a long-lived session.
 */

export const SEEN_MAIL_MAX = 1000;

/** Track a seen correlation ID with O(1) FIFO eviction; returns true if new. */
export function recordSeenId(
  seen: Set<string>,
  id: string,
  max: number = SEEN_MAIL_MAX,
): boolean {
  if (seen.has(id)) return false;
  // max <= 0 would otherwise leave the set unbounded.
  const limit = max > 0 ? max : SEEN_MAIL_MAX;
  if (seen.size >= limit) {
    const oldest = seen.values().next().value;
    if (oldest !== undefined) seen.delete(oldest);
  }
  seen.add(id);
  return true;
}

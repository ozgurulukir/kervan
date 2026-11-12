/**
 * Attachment merge contract for submitMessage payloads.
 *
 * `/doc` stages attachments in `pendingAttachments` with the promise that
 * they are "sent with the next message". Every REPL submit path (typed and
 * voice) must consume them through this helper so the promise holds — inline
 * `@file` attachments come first, staged `/doc` attachments are appended.
 */
export function applyPendingAttachments(
  payload: Record<string, unknown>,
  pending: Array<Record<string, unknown>>,
): Record<string, unknown> {
  if (pending.length === 0) return payload;
  const existing =
    (payload.attachments as Array<Record<string, unknown>>) || [];
  return { ...payload, attachments: [...existing, ...pending] };
}

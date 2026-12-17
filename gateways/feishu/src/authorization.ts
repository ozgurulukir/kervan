/** Pure inbound authorization checks kept independent from gateway startup. */

export interface FeishuSenderPolicy {
  allowedUserIds: readonly string[] | undefined;
  /** Explicit opt-in: any well-formed sender id is accepted (#1202). */
  allowAnySender?: boolean;
}

export function isAllowedChat(
  chatId: string,
  allowedChatIds: readonly string[],
): boolean {
  return (
    typeof chatId === "string" &&
    chatId.trim().length > 0 &&
    !/[\u0000-\u001f\u007f]/.test(chatId) &&
    allowedChatIds.includes(chatId)
  );
}

/**
 * Check sender identity (open_id or user_id) against the configured
 * allowlist. Empty allowlist denies by default; `allowAnySender` must be
 * explicitly true to restore chat-only authorization (#1202). Control
 * characters are rejected in both modes so the opt-in is not an injection
 * surface.
 */
export function isAllowedSender(
  senderId: string | undefined,
  allowedUserIds: readonly string[] | undefined,
  allowAnySender = false,
): boolean {
  if (
    typeof senderId !== "string" ||
    senderId.trim().length === 0 ||
    /[\u0000-\u001f\u007f]/.test(senderId)
  ) {
    return false;
  }
  // The opt-in fills the empty-allowlist case only: an explicit allowlist
  // stays authoritative, so setting both cannot widen access (#1202 review).
  if (allowAnySender === true && !allowedUserIds?.length) return true;
  return Array.isArray(allowedUserIds) && allowedUserIds.includes(senderId);
}

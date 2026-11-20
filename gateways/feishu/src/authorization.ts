/** Pure inbound authorization checks kept independent from gateway startup. */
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

/** Check sender identity (open_id or user_id) against optional allowlist (#533). */
export function isAllowedSender(
  senderId: string | undefined,
  allowedUserIds: readonly string[] | undefined,
): boolean {
  if (!allowedUserIds || allowedUserIds.length === 0) {
    // If no user allowlist is configured, keep backward-compatible chat-only policy
    return true;
  }
  return (
    typeof senderId === "string" &&
    senderId.trim().length > 0 &&
    !/[\u0000-\u001f\u007f]/.test(senderId) &&
    allowedUserIds.includes(senderId)
  );
}

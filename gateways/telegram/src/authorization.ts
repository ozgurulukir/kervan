/** Pure inbound authorization checks, kept independent from Telegram startup. */

/**
 * Chat-id allowlist: the historical policy. Groups are allowlisted as chats,
 * which (before #469) let any member drive the daemon.
 */
export function isAllowedChat(
  chatId: number,
  allowedChatIds: readonly number[],
): boolean {
  return Number.isSafeInteger(chatId) && allowedChatIds.includes(chatId);
}

/**
 * Sender allowlist (#469): when `allowedUserIds` is configured, the SENDER's
 * numeric user id must be on it — in private chats and in groups alike. An
 * empty list keeps the chat-id-only policy for backward compatibility; the
 * gateway logs a startup warning whenever a group chat is allowlisted
 * without a sender list, because there every member (and anyone a member
 * invites) inherits full daemon control.
 */
export function isAllowedSender(
  senderId: number | undefined,
  allowedUserIds: readonly number[],
): boolean {
  if (allowedUserIds.length === 0) return true; // legacy policy
  return (
    senderId !== undefined &&
    Number.isSafeInteger(senderId) &&
    allowedUserIds.includes(senderId)
  );
}

/**
 * Whether a chat id is a Telegram group/supergroup (negative ids) — used for
 * the startup risk warning.
 */
export function isGroupChatId(chatId: number): boolean {
  return Number.isSafeInteger(chatId) && chatId < 0;
}

/** Commands that mutate durable daemon state or grant trust (#469). */
export const PRIVILEGED_COMMANDS: ReadonlySet<string> = new Set([
  "/trust",
  "/config",
  "/task",
  "/task_stop",
  "/cron",
  "/wake",
  "/team",
  "/mesh",
]);

/**
 * Privileged commands are refused outside direct messages (#469): in a group
 * the escalation chain "any member → durable global trust → agent that reads
 * and writes outside project directories" collapses authorization to "anyone
 * in the room".
 */
export function isPrivilegedCommandAllowed(
  command: string,
  isPrivateChat: boolean,
): boolean {
  return !PRIVILEGED_COMMANDS.has(command) || isPrivateChat;
}

export function warnIfGroupWithoutSenderAllowlist(
  allowedUserIds: readonly number[],
  allowedChatIds: readonly number[],
  warn: (msg: string) => void,
): void {
  if (allowedUserIds.length === 0 && allowedChatIds.some(isGroupChatId)) {
    warn(
      "RISK: a group chat is allowlisted but telegram.allowedUserIds is empty — ANY group member can drive the daemon and approve tool calls. Set allowedUserIds to the numeric user ids allowed to operate the bot.",
    );
  }
}

export function isPromptBoundReply(
  pendingMessageId: number | undefined,
  replyToMessageId: number | undefined,
): boolean {
  return (
    pendingMessageId !== undefined && replyToMessageId === pendingMessageId
  );
}

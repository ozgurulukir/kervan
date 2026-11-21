/**
 * PermissionManager — state machine for Telegram tool-use permission requests.
 *
 * Adapted for Telegram's interactive surface:
 *   1. Formats an HTML prompt with inline buttons (Allow / Always / Deny).
 *   2. Registers the request per chat with an auto-expiry window taken from
 *      the daemon's `ask_timeout_secs` (carried by each permission_request
 *      event); on expiry or supersede the caller denies the request with the
 *      daemon.
 *   3. Parses a plain-text reply as a fallback decision path
 *      (y/yes/allow, a/always, n/no/deny).
 *
 * The decision is delivered through the CONTROL channel — the daemon's serial
 * main-connection loop is parked while a turn is in flight, exactly when a
 * permission gate is open.
 *
 * Telegram constraint: `callback_data` is capped at 64 bytes and daemon
 * `tool_use_id`s run 40–60 chars, so the keyboard carries the DECISION only
 * ("perm:allow" / "perm:always" / "perm:deny") and the pending request is
 * looked up per chat — at most one can be open at a time per chat.
 */

import {
  BasePermissionManager,
  parsePermissionReply,
  escapeHtml,
  PERMISSION_TIMEOUT_MS,
  LATE_REPLY_GRACE_MS,
  LATE_PERMISSION_ACK,
  type PendingPermissionRequest,
  type PermissionDecision,
} from "kervan-ipc/gateway";

export {
  parsePermissionReply,
  PERMISSION_TIMEOUT_MS,
  LATE_REPLY_GRACE_MS,
  LATE_PERMISSION_ACK,
  type PermissionDecision,
};

export interface PendingPermission extends PendingPermissionRequest {
  tool_use_id: string;
  tool_name: string;
  /** Message id of the prompt, so the decision can replace it. */
  message_id?: number;
}

/**
 * Build the HTML permission prompt: tool name + optional out-of-boundary
 * target + truncated input preview + keyword hints for the reply fallback.
 *
 * @param timeoutSecs The daemon's auto-deny window for this ask, rendered in
 *                    the hint so the user sees the real schedule.
 * @param targetPath  Resolved absolute path when the prompt exists because
 *                    the target falls outside the project dirs (the daemon's
 *                    `target_path` event field), shown prominently so the
 *                    user knows what the decision actually opens up.
 */
export function formatPermissionRequest(
  toolName: string,
  inputPreview: string,
  timeoutSecs: number,
  targetPath?: string,
): string {
  const preview = inputPreview ? escapeHtml(inputPreview) : "—";
  const lines = [
    "🔐 <b>Permission Request</b>",
    `Tool: <code>${escapeHtml(toolName)}</code>`,
  ];
  if (targetPath) {
    lines.push(
      `Target: <code>${escapeHtml(targetPath)}</code> (outside project dirs)`,
    );
  }
  lines.push(
    `Input: <code>${preview}</code>`,
    "",
    `Reply <b>y</b> to allow / <b>a</b> to always allow / <b>n</b> to deny (auto-denied after ${timeoutSecs}s)`,
  );
  return lines.join("\n");
}

/** Build the inline keyboard markup for a fresh prompt. */
export function buildPermissionKeyboard(): Record<string, unknown> {
  return {
    inline_keyboard: [
      [
        { text: "✅ Allow", callback_data: "perm:allow" },
        { text: "❌ Deny", callback_data: "perm:deny" },
      ],
      [{ text: "🔁 Always allow this tool", callback_data: "perm:always" }],
    ],
  };
}

/**
 * Manages pending permission requests on behalf of the Telegram Gateway.
 * One pending request per chat — a new request supersedes the previous one.
 *
 * The state machine (supersede, auto-expiry, late-reply grace via
 * `isRecentlyResolved`, cleanup) lives in the shared `BasePermissionManager`;
 * feishu and whatsapp extend the same base, so a permission-protocol fix
 * lands on all three surfaces at once. Telegram adds only its channel shape:
 * numeric chat ids and a pending request carrying the prompt's message id.
 */
export class TelegramPermissionManager extends BasePermissionManager<
  number,
  PendingPermission
> {}

/**
 * Kervan Telegram Gateway — connects to the daemon as a second client via UDS.
 * Each connection gets its own QueryEngine with independent conversation history.
 * The gateway is a SEPARATE process from the daemon and CLI.
 */
import * as fs from "fs";
import * as path from "path";
import * as os from "os";
import {
  IpcClient,
  attachControlChannel,
  type ControlChannel,
  type DaemonConnector,
  type DaemonInfo,
} from "kervan-ipc";
import { createLogger } from "kervan-ipc/logger";
import { isOwnStreamEvent } from "kervan-ipc/gateway";
import { Bot, InputFile, type Context, type User } from "node-telegram-bot-api";
import { fromPath, run } from "node-telegram-bot-api/node";
import {
  parseDocument,
  buildDocumentBlock,
  buildImageBlock,
} from "./docParser.js";
import {
  parseCommand,
  isRegisteredCommand,
  formatError,
  COMMAND_REGISTRY,
  type SessionState,
} from "./commands.js";
import { splitMessage } from "./messageSplitter.js";
import {
  isAllowedChat,
  isAllowedSender,
  isGroupChatId,
  isPrivilegedCommandAllowed,
} from "./authorization.js";
import {
  LATE_PERMISSION_ACK,
  TelegramPermissionManager,
  buildPermissionKeyboard,
  formatPermissionRequest,
  parsePermissionReply,
  type PermissionDecision,
} from "./permission.js";
import { loadConfig, kervanHome } from "./config.js";
import {
  resolveEscalationChat,
  startEscalationPush,
  type EscalationPushHandle,
} from "./escalations.js";
import { createProxiedFetch, describeProxy } from "./proxyFetch.js";
import { connectToDaemon } from "./daemon.js";
import {
  isWorkspaceUntrustedError,
  workspaceUntrustedMessage,
} from "kervan-ipc/trust";
import { ChatQueue } from "./chatQueue.js";
import { markdownToTelegramHtml, extractBase64Images } from "./media.js";
import { createCommandHandlers } from "./handlers.js";
import { pathToFileURL } from "url";

const logger = createLogger("telegram");

// ── Global error handlers ──
process.on("uncaughtException", (err) => {
  logger.error(`UNCAUGHT: ${String(err)}`);
  process.exit(1);
});
process.on("unhandledRejection", (err) => {
  logger.error(`UNHANDLED REJECTION: ${String(err)}`);
  process.exit(1);
});

const PID_FILE = path.join(os.homedir(), ".kervan", "telegram-gateway.pid");
const MAX_TG_MSG = 4096;
/** Characters of thinking text / tool input shown as a preview. */
const PREVIEW_CHARS = 200;
/** Hard cap on queued messages per chat; over-cap messages get a clear notice. */
const MAX_QUEUE_LENGTH = 5;
/** Characters of tool output kept in error notifications. */
const TOOL_OUTPUT_PREVIEW_CHARS = 500;

// ═══════════════════════════════════════════════════════════════
// Thinking-preview policy (💬 Thought previews)
// ═══════════════════════════════════════════════════════════════

/** How 💭 Thought previews are emitted across thinking→assistant transitions. */
export type ThinkingPreviewMode = "off" | "capped" | "all";

/**
 * Map the KERVAN_TG_THINKING env value onto a preview policy:
 * "off" → never send; "all" → old behavior (every transition);
 * anything else (unset, "first", garbage) → capped at one per turn.
 */
export function resolveThinkingPreviewMode(
  raw: string | undefined,
): ThinkingPreviewMode {
  if (raw === "off") return "off";
  if (raw === "all") return "all";
  return "capped";
}

/** Read once at gateway startup — per-process policy, not per-turn. */
const THINKING_PREVIEW_MODE = resolveThinkingPreviewMode(
  process.env.KERVAN_TG_THINKING,
);

/**
 * Owns the 💭 Thought flush policy for thinking→assistant transitions.
 *
 * Encapsulates everything the `assistant_chunk` flush path needs so the
 * decision logic is unit-testable without a live Telegram connection:
 * the per-turn cap (one preview per telegram turn), the resolver guard
 * (defense in depth against foreign events accepted by the legacy-daemon
 * fallback), and the KERVAN_TG_THINKING knob. The accumulator is always
 * dropped on flush, even when nothing is sent.
 */
export function createThinkingPreviewFlusher(deps: {
  mode: ThinkingPreviewMode;
  sendMessage: (
    chatId: number,
    text: string,
    options?: Record<string, unknown>,
  ) => Promise<unknown>;
  /** True while a turn is pending for the chat (resultResolvers). */
  hasPendingResolver: (chatId: number) => boolean;
  /** Drops the chat's thinking accumulator. */
  clearAccumulator: (chatId: number) => void;
}) {
  // Per-chat budget: at most one 💭 preview per telegram turn (capped mode).
  const sentThisTurn = new Set<number>();
  return {
    /** Turn start: hand the chat a fresh one-preview budget. */
    beginTurn(chatId: number): void {
      sentThisTurn.delete(chatId);
    },
    /** Turn end / cleanup: drop the budget so the next turn starts fresh. */
    endTurn(chatId: number): void {
      sentThisTurn.delete(chatId);
    },
    /** Test/observability hook: has this chat spent its preview budget? */
    isSent(chatId: number): boolean {
      return sentThisTurn.has(chatId);
    },
    /**
     * Flush accumulated thinking text (or discard it) per policy.
     * Always clears the accumulator, even when no preview is sent.
     */
    async flush(chatId: number, acc: string | undefined): Promise<void> {
      if (!acc || acc.length === 0) return;
      // Resolver guard first: with the ownership gate active this is always
      // true for reached events, but the legacy-daemon fallback (no
      // client_id) still accepts foreign events — those must be discarded
      // silently, without spending the budget or leaking reasoning text.
      if (!deps.hasPendingResolver(chatId)) {
        deps.clearAccumulator(chatId);
        return;
      }
      if (deps.mode === "off") {
        deps.clearAccumulator(chatId);
        return;
      }
      if (deps.mode === "capped" && sentThisTurn.has(chatId)) {
        deps.clearAccumulator(chatId);
        return;
      }
      const thinkLen = Math.round(acc.length / 4);
      const preview =
        acc.length > PREVIEW_CHARS ? acc.slice(0, PREVIEW_CHARS) + "…" : acc;
      try {
        await deps.sendMessage(
          chatId,
          `💭 <i>Thought (${thinkLen}tok)</i>\n<blockquote>${preview.replace(/</g, "&lt;").replace(/>/g, "&gt;")}</blockquote>`,
          { parse_mode: "HTML" },
        );
      } catch {}
      if (deps.mode === "capped") sentThisTurn.add(chatId);
      deps.clearAccumulator(chatId);
    },
  };
}

// ═══════════════════════════════════════════════════════════════
// Main gateway — bot construction, event wiring, shutdown
// ═══════════════════════════════════════════════════════════════
async function main() {
  const config = loadConfig();

  if (!config.token) {
    logger.error("Error: Telegram bot token not set.");
    logger.error(
      "Set telegram.token in ~/.kervan/config.json or TELEGRAM_BOT_TOKEN env var.",
    );
    process.exit(1);
  }
  if (config.allowedChatIds.length === 0) {
    logger.error(
      "Cannot start because no chat allowlist is configured. To fix, set allowedChatIds in config.json.",
    );
    process.exit(1);
  }
  // #469: an allowlisted GROUP without a sender allowlist means every
  // member (and anyone a member invites) inherits full daemon control.
  if (
    config.allowedUserIds.length === 0 &&
    config.allowedChatIds.some(isGroupChatId)
  ) {
    logger.warn(
      "RISK: a group chat is allowlisted but telegram.allowedUserIds is empty — ANY group member can drive the daemon and approve tool calls. Set allowedUserIds to the numeric user ids allowed to operate the bot.",
    );
  }

  logger.info("Kervan Telegram Gateway starting (daemon mode)...");

  // ── Egress proxy (fail fast, before any connection is made) ──
  // Both the Bot transport and the raw file downloads route through this one
  // fetch, so a configured proxy cannot be bypassed by a stray call site.
  let telegramFetch: typeof fetch;
  let egressMode: string;
  try {
    telegramFetch = createProxiedFetch(config.proxy);
    egressMode = describeProxy(config.proxy);
  } catch (err: any) {
    logger.error(err.message);
    process.exit(1);
  }
  logger.info(`Telegram egress: ${egressMode}`);

  // ── Discover and connect to daemon ──
  logger.info("Discovering Kervan daemon...");
  let ipcClient: IpcClient;
  let daemonInfo: DaemonInfo;
  let sessionState: SessionState;
  let daemonConnector: DaemonConnector;
  let control: ControlChannel;
  // This connection's shared-session client id. null = legacy daemon that
  // never assigned one (ownership filtering disabled).
  let ownClientId: number | null = null;
  try {
    const conn = await connectToDaemon();
    ipcClient = conn.client;
    daemonInfo = conn.info;
    daemonConnector = conn.connector;
    sessionState = conn.sessionState;
    ownClientId = conn.clientId;
    // Observability: knowing whether stream/event filtering is actually
    // enforced saves an entire diagnosis session when duplicate/foreign
    // messages show up in the chat.
    logger.info(
      ownClientId !== null
        ? `Ownership gate ACTIVE (client_id=${ownClientId})`
        : "Ownership gate INACTIVE (legacy daemon, no client_id)",
    );
    // Abort must not wait behind an in-flight turn on the serial main
    // connection — deliver it via the dedicated control channel.
    control = await attachControlChannel({
      socketPath: conn.info.socket,
      initParams: conn.initParams,
      fallbackClient: ipcClient,
    });
    logger.info(
      `Connected to daemon pid=${daemonInfo.pid} cwd=${daemonInfo.cwd} session=${daemonInfo.session_id}`,
    );
  } catch (err: any) {
    const trustDeny = isWorkspaceUntrustedError(err);
    if (trustDeny) {
      // Fail closed with the operator-facing remediation. No inline
      // approval card on a messaging surface: reflexive taps are exactly
      // the failure mode the trust gate exists to prevent. Grant from the
      // host, then restart the gateway.
      logger.error(workspaceUntrustedMessage(trustDeny));
    } else {
      logger.error(`Failed to connect to daemon: ${err.message}`);
    }
    process.exit(1);
  }

  // ── Start Telegram bot ──
  const bot = new Bot(config.token, { fetch: telegramFetch });
  const sendMessage = (
    chatId: number,
    text: string,
    options?: Record<string, unknown>,
  ) => bot.api.sendMessage({ chat_id: chatId, text, ...options });
  const sendChatAction = (chatId: number, action: string) =>
    bot.api.sendChatAction({ chat_id: chatId, action });
  const sendPhoto = async (
    chatId: number,
    photo: string | InputFile,
    options?: Record<string, unknown>,
  ) =>
    bot.api.sendPhoto({
      chat_id: chatId,
      photo: typeof photo === "string" ? await fromPath(photo) : photo,
      ...options,
    });
  const sendDocument = async (
    chatId: number,
    document: string | InputFile,
    options?: Record<string, unknown>,
  ) =>
    bot.api.sendDocument({
      chat_id: chatId,
      document:
        typeof document === "string" ? await fromPath(document) : document,
      ...options,
    });
  const getFileLink = async (fileId: string): Promise<string> => {
    const file = await bot.api.getFile({ file_id: fileId });
    if (!file.file_path) throw new Error("Telegram returned no file path");
    return `https://api.telegram.org/file/bot${config.token}/${file.file_path}`;
  };

  let botInfo: User;
  try {
    botInfo = await bot.api.getMe();
    logger.info(`Telegram bot @${botInfo.username} ready.`);

    // Keep the server-side command menu in sync with the registry. The menu
    // persists per-bot at Telegram; without this, stale entries left by
    // whatever previously used this bot token would linger forever.
    try {
      await bot.api.setMyCommands({
        commands: Object.entries(COMMAND_REGISTRY).map(([name, def]) => ({
          command: name.slice(1),
          description: def.description,
        })),
      });
    } catch (err: any) {
      logger.warn(`Failed to update command menu: ${err.message}`);
    }
    // Same persistence applies to the bot description — keep it clean too.
    try {
      await bot.api.setMyDescription({
        description:
          "Kervan — AI coding assistant with persistent memory. Talk to your project from anywhere.",
      });
    } catch (err: any) {
      logger.warn(`Failed to update bot description: ${err.message}`);
    }
  } catch (err: any) {
    logger.error(`Failed to connect to Telegram API: ${err.message}`);
    process.exit(1);
  }

  bot.catch((err: unknown) => {
    logger.error(
      `Telegram update error: ${err instanceof Error ? err.message : String(err)}`,
    );
  });

  // ── Mailbox escalation push (issue #159) ──
  // The daemon records envelope-loss escalations on the fleet event feed
  // (<home>/events/live.jsonl), never on the IPC socket — tail the feed and
  // push each one to the operator chat so envelope loss is noticed without
  // watching the web feed.
  let escalationPush: EscalationPushHandle | null = null;
  const escalationChatId = resolveEscalationChat(config);
  if (escalationChatId === null) {
    logger.warn(
      "No escalation chat resolved; mailbox escalations stay feed-only.",
    );
  } else {
    escalationPush = startEscalationPush({
      kervanHome: kervanHome(),
      chatId: escalationChatId,
      sendMessage,
      log: (line) => logger.warn(line),
    });
    logger.info(`Mailbox escalation push armed (chat ${escalationChatId}).`);
  }

  // ── Write PID file ──
  const pidData = {
    pid: process.pid,
    bot_username: botInfo.username,
    daemon_pid: daemonInfo.pid,
    daemon_session_id: daemonInfo.session_id,
    started_at: new Date().toISOString(),
  };
  fs.mkdirSync(path.dirname(PID_FILE), { recursive: true });
  fs.writeFileSync(PID_FILE, JSON.stringify(pidData, null, 2));
  logger.info(`PID file: ${PID_FILE}`);

  // ── Per-chat state ──
  const chatQueue = new ChatQueue();
  // Per-chat response accumulator and completion signal
  const accumulators = new Map<number, string>();
  const thinkingAccumulators = new Map<number, string>();
  const resultResolvers = new Map<number, () => void>();
  // 💭 Thought preview policy: cap/knob decisions live in one place so the
  // flush path stays thin (see createThinkingPreviewFlusher above).
  const thinkingPreviews = createThinkingPreviewFlusher({
    mode: THINKING_PREVIEW_MODE,
    sendMessage,
    hasPendingResolver: (chatId) => resultResolvers.has(chatId),
    clearAccumulator: (chatId) => {
      thinkingAccumulators.delete(chatId);
    },
  });
  // Per-chat pending attachments (for document/image uploads)
  const pendingAttachments = new Map<number, Record<string, unknown>[]>();
  let activeChatId: number | null = null;
  // Chats whose queued message was left in place because another turn held the
  // single slot; retried when that turn finishes (#471).
  const waitingChats = new Set<number>();

  // ── Permission prompt state ──
  const permissionManager = new TelegramPermissionManager();

  /**
   * Apply a user's decision to the chat's pending permission request: clear
   * the pending entry, forward the decision via the control channel (the
   * daemon's main loop is parked mid-turn), and replace the prompt message.
   */
  async function applyPermissionDecision(
    chatId: number,
    decision: PermissionDecision,
  ): Promise<"none" | "applied" | "stale"> {
    const pending = permissionManager.resolve(chatId);
    if (!pending) return "none";
    // "Always" records a whole-tool allow rule keyed by the tool name.
    const rule = decision === "allow_always" ? pending.tool_name : undefined;
    let delivered = false;
    try {
      const res = await control.request<{ delivered: boolean }>(
        "permissionResponse",
        { tool_use_id: pending.tool_use_id, decision, rule },
      );
      delivered = res?.delivered === true;
    } catch {}
    const label =
      decision === "allow"
        ? "✅ Allowed"
        : decision === "allow_always"
          ? "🔁 Always allowed this tool"
          : "❌ Denied";
    const stale = delivered
      ? ""
      : "\n\n<i>(request already handled elsewhere)</i>";
    if (pending.message_id !== undefined) {
      // Replacing the text also drops the inline keyboard.
      bot.api
        .editMessageText({
          chat_id: chatId,
          message_id: pending.message_id,
          text: `${label} <code>${pending.tool_name}</code>${stale}`,
          parse_mode: "HTML",
        })
        .catch((err) => {
          logger.debug(
            `Failed to edit permission message: ${err instanceof Error ? err.message : String(err)}`,
          );
        });
    }
    return delivered ? "applied" : "stale";
  }

  // ── Stream event handler ──
  ipcClient.onNotification("stream/event", async (params: unknown) => {
    // Ownership gate (audit F2): a shared-session daemon fans every run's
    // stream to ALL connected IPC clients. Keep only events produced by this
    // connection's own run — foreign and untagged events are dropped (see
    // kervan-ipc/gateway streamOwnership for the legacy-daemon fallback).
    if (!isOwnStreamEvent(params, ownClientId)) return;
    const event = params as Record<string, unknown>;
    const chatId = activeChatId;
    if (chatId === null) return;

    switch (event.type) {
      case "assistant_chunk": {
        const content = (event as { content: string }).content || "";
        // Flush accumulated thinking per policy (cap/knob/resolver guard
        // live in the flusher) before the reply text starts arriving.
        await thinkingPreviews.flush(chatId, thinkingAccumulators.get(chatId));
        const current = accumulators.get(chatId) ?? "";
        accumulators.set(chatId, current + content);
        break;
      }

      case "thinking_chunk": {
        const content = (event as { content: string }).content || "";
        const current = thinkingAccumulators.get(chatId) ?? "";
        thinkingAccumulators.set(chatId, current + content);
        break;
      }

      case "tool_use": {
        const toolName =
          (event as { tool_name: string }).tool_name || "unknown";
        try {
          await sendMessage(chatId, `⚡ ${toolName}`);
        } catch {}
        break;
      }

      case "permission_request": {
        const pr = event as {
          tool_use_id: string;
          tool_name: string;
          input?: unknown;
          ask_timeout_secs?: number;
          target_path?: string;
        };
        const preview = JSON.stringify(pr.input ?? {}).slice(0, PREVIEW_CHARS);
        // Mirror the daemon's exact auto-deny window for this ask (fallback
        // = the daemon default, for malformed/old-daemon events).
        const timeoutSecs = Math.max(1, pr.ask_timeout_secs ?? 300);
        try {
          const sent = await sendMessage(
            chatId,
            formatPermissionRequest(
              pr.tool_name || "unknown",
              preview,
              timeoutSecs,
              pr.target_path,
            ),
            {
              parse_mode: "HTML",
              reply_markup: buildPermissionKeyboard(),
            },
          );
          permissionManager.register(
            chatId,
            {
              tool_use_id: pr.tool_use_id || "",
              tool_name: pr.tool_name || "unknown",
              message_id: (sent as { message_id?: number })?.message_id,
            },
            async (cid, toolUseId, reason) => {
              // Expiry/supersede must deny with the daemon so the parked turn
              // resumes. The daemon's own auto-deny always fires first (its
              // timer starts before ours), so `delivered` is usually false
              // here — notify the user for a real expiry regardless.
              try {
                await control.request("permissionResponse", {
                  tool_use_id: toolUseId,
                  decision: "deny",
                });
              } catch {}
              if (reason === "timeout") {
                try {
                  await sendMessage(
                    cid,
                    "⏰ Permission request timed out and was auto-denied.",
                  );
                } catch {}
              }
            },
            timeoutSecs * 1000,
          );
        } catch {}
        break;
      }

      case "tool_result": {
        const tr = event as { is_error: boolean; output: unknown };
        if (tr.is_error) {
          const output =
            typeof tr.output === "string"
              ? tr.output
              : JSON.stringify(tr.output);
          const truncated =
            output.length > TOOL_OUTPUT_PREVIEW_CHARS
              ? output.slice(0, TOOL_OUTPUT_PREVIEW_CHARS) + "..."
              : output;
          try {
            await sendMessage(chatId, `❌ Tool error: ${truncated}`);
          } catch {}
        } else {
          // Get output as string
          const outputStr =
            typeof tr.output === "string"
              ? tr.output
              : JSON.stringify(tr.output ?? "");

          // Helper: extract images from tool result content items
          // Supports multiple formats:
          //   MCP format:      { type: "image", data: "base64...", mimeType: "image/png" }
          //   Anthropic format: { type: "image", source: { type: "base64", media_type: "image/png", data: "base64..." } }
          //   Content array:   { content: [{ type: "image", ... }] }
          function extractImagesFromContent(
            content: any[],
          ): { buffer: Buffer; mediaType: string }[] {
            const imgs: { buffer: Buffer; mediaType: string }[] = [];
            for (const item of content) {
              if (item?.type !== "image") continue;
              // Anthropic format: data inside source
              if (
                item.source?.type === "base64" &&
                typeof item.source.data === "string" &&
                item.source.data.length > 100
              ) {
                const mediaType = item.source.media_type || "image/png";
                const ext = mediaType.split("/")[1] || "png";
                imgs.push({
                  buffer: Buffer.from(item.source.data, "base64"),
                  mediaType: ext,
                });
              }
              // MCP format: data at top level
              else if (
                typeof item.data === "string" &&
                item.data.length > 100
              ) {
                const ext =
                  (item.mimeType || item.media_type || "image/png").split(
                    "/",
                  )[1] || "png";
                imgs.push({
                  buffer: Buffer.from(item.data, "base64"),
                  mediaType: ext,
                });
              }
            }
            return imgs;
          }

          // Helper: send an image buffer via the Telegram photo adapter
          async function sendToolResultImage(
            chatId: number,
            img: { buffer: Buffer; mediaType: string },
            index: number,
            caption?: string,
          ): Promise<void> {
            const ext = img.mediaType === "jpeg" ? "jpg" : img.mediaType;
            const tmpFile = path.join(
              os.tmpdir(),
              `kervan-img-${Date.now()}-${index}.${ext}`,
            );
            try {
              fs.writeFileSync(tmpFile, img.buffer);
              const cap =
                caption ||
                (index === 0
                  ? "📸 Image generated"
                  : `📸 Image generated (${index + 1})`);
              await sendPhoto(chatId, tmpFile, { caption: cap });
            } finally {
              try {
                fs.unlinkSync(tmpFile);
              } catch {
                // Already gone or never written.
              }
            }
          }

          let sent = false;
          try {
            const parsed =
              typeof tr.output === "object" && tr.output !== null
                ? (tr.output as any)
                : JSON.parse(outputStr);

            // Case 1: Top-level image object (ImageGenTool format)
            // { type: "image", source: { type: "base64", media_type: "...", data: "..." } }
            if (
              parsed?.type === "image" &&
              parsed?.source?.data &&
              parsed.source.data.length > 100
            ) {
              const mediaType = parsed.source.media_type || "image/png";
              const ext = mediaType.split("/")[1] || "png";
              const buffer = Buffer.from(parsed.source.data, "base64");
              const caption = parsed.prompt
                ? `📸 ${parsed.prompt}`
                : "📸 Image generated";
              await sendToolResultImage(
                chatId,
                { buffer, mediaType: ext },
                0,
                caption,
              );
              sent = true;
            }
            // Case 2: Content array format (MCP tools)
            // { content: [{ type: "image", data: "...", mimeType: "..." }] }
            else if (Array.isArray(parsed?.content)) {
              const images = extractImagesFromContent(parsed.content);
              const results = await Promise.allSettled(
                images.map((img, i) => sendToolResultImage(chatId, img, i)),
              );
              for (const res of results) {
                if (res.status === "fulfilled") {
                  sent = true;
                } else {
                  logger.error(
                    `Failed to send tool result image: ${res.reason}`,
                  );
                }
              }
            }
            // Case 3: Top-level MCP image (data at root)
            // { type: "image", data: "base64...", mimeType: "image/png" }
            else if (
              parsed?.type === "image" &&
              typeof parsed?.data === "string" &&
              parsed.data.length > 100
            ) {
              const ext =
                (parsed.mimeType || "image/png").split("/")[1] || "png";
              const buffer = Buffer.from(parsed.data, "base64");
              await sendToolResultImage(chatId, { buffer, mediaType: ext }, 0);
              sent = true;
            }
          } catch {
            // JSON parse failed (likely truncated output) — extract base64 with regex
            const b64Match = outputStr.match(
              /"data"\s*:\s*"([A-Za-z0-9+/=]{1000,})"/,
            );
            if (b64Match) {
              const tmpFile = path.join(
                os.tmpdir(),
                `kervan-img-${Date.now()}.png`,
              );
              try {
                fs.writeFileSync(tmpFile, Buffer.from(b64Match[1], "base64"));
                await sendPhoto(chatId, tmpFile, {
                  caption: "📸 Image generated",
                });
                sent = true;
              } catch (err) {
                logger.error(
                  `Failed to extract/send image from truncated output: ${err}`,
                );
              } finally {
                try {
                  fs.unlinkSync(tmpFile);
                } catch {
                  // Already gone or never written.
                }
              }
            }
          }
          if (sent) {
            // Don't send redundant text message — the photo was already sent
          }
        }
        break;
      }

      case "error": {
        const err = event as { code: string; message: string };
        // Resolve FIRST: an orphaned error (no pending turn here — e.g. a
        // late duplicate) must not spam the chat with ❌ noise.
        const resolver = resultResolvers.get(chatId);
        if (!resolver) break;
        try {
          await sendMessage(
            chatId,
            `❌ [${err.code || "ERROR"}] ${err.message || "Unknown error"}`,
          );
        } catch {}
        // Signal completion
        resultResolvers.delete(chatId);
        thinkingPreviews.endTurn(chatId);
        resolver();
        break;
      }

      case "result": {
        // Never send a completion with no pending resolver: a late/foreign
        // result would flush a stale or half-accumulated buffer into the
        // chat. Drop the leftovers instead.
        const resolver = resultResolvers.get(chatId);
        if (!resolver) {
          accumulators.delete(chatId);
          thinkingAccumulators.delete(chatId);
          thinkingPreviews.endTurn(chatId);
          break;
        }
        const accumulated = accumulators.get(chatId) ?? "";
        if (accumulated.length > 0) {
          // Extract and send base64 images as real photos
          const { text, images } = extractBase64Images(accumulated);
          if (images.length > 0) {
            logger.info(
              `Extracted ${images.length} image(s) from accumulated text (${accumulated.length} chars)`,
            );
          }
          // Send text first
          if (text.trim().length > 0) {
            const chunks = splitMessage(text, MAX_TG_MSG);
            for (const chunk of chunks) {
              try {
                await sendMessage(chatId, markdownToTelegramHtml(chunk), {
                  parse_mode: "HTML",
                });
              } catch {
                try {
                  await sendMessage(chatId, chunk);
                } catch (err) {
                  logger.error(`Failed to send Telegram message: ${err}`);
                }
              }
            }
          }
          // Then send images
          for (const img of images) {
            const tmpFile = path.join(
              os.tmpdir(),
              `kervan-img-${Date.now()}-${Math.random().toString(36).slice(2, 6)}.png`,
            );
            try {
              fs.writeFileSync(tmpFile, img.buffer);
              await sendPhoto(chatId, tmpFile, {
                caption: img.caption || undefined,
              });
            } catch (err) {
              logger.error(
                `Failed to send photo (${img.buffer.length} bytes): ${err}`,
              );
            } finally {
              // Always remove the temp file, even when the send failed,
              // so failed sends do not leak temp PNGs.
              try {
                fs.unlinkSync(tmpFile);
              } catch {
                // Already gone or never written.
              }
            }
          }
        }
        accumulators.delete(chatId);
        thinkingAccumulators.delete(chatId);
        thinkingPreviews.endTurn(chatId);
        // Signal completion
        resultResolvers.delete(chatId);
        resolver();
        break;
      }
    }
  });

  // The daemon reassigns this connection's client id when the shared session
  // is switched (/project switch). The notification is written through the
  // same ordered socket BEFORE the switch RPC response, so updating here is
  // race-free: the next submitted turn is already attributed to the new id
  // (audit F5).
  ipcClient.onNotification("client_id_changed", (params: unknown) => {
    const next = (params as { client_id?: number } | null)?.client_id;
    if (typeof next === "number") {
      logger.info(`Daemon switched this connection to client_id=${next}`);
      ownClientId = next;
    }
  });

  // ── Handle daemon disconnect ──
  ipcClient.onDisconnect(() => {
    logger.warn("Daemon connection lost. Shutting down.");
    bot.stop();
    try {
      fs.unlinkSync(PID_FILE);
    } catch {}
    process.exit(1);
  });

  // ── Command handler dispatch table ──
  const commandHandlers = createCommandHandlers({
    ipcClient,
    control,
    daemonInfo,
    botUsername: botInfo.username!,
    sessionState,
    daemonConnector,
    sendDocument,
    quitGateway: () => {
      bot.stop();
      // Close the control channel before the main connection: disconnecting
      // the main client fires its onDisconnect handler, which exits the
      // process and would skip this cleanup.
      control.close().catch((err) => {
        logger.debug(
          `Failed to close control channel on quit: ${err instanceof Error ? err.message : String(err)}`,
        );
      });
      ipcClient.disconnect().catch(() => {});
      try {
        fs.unlinkSync(PID_FILE);
      } catch {}
      process.exit(0);
    },
  });

  // ── Process a single message for a chat ──
  async function processMessage(
    chatId: number,
    text: string,
    attachments?: Record<string, unknown>[],
  ): Promise<void> {
    // Single-slot rule: never steal the active slot from a chat whose turn is
    // still in flight (e.g. parked on a permission prompt), or that chat's
    // stream events would be dropped and its queue wedged forever.
    if (activeChatId !== null && activeChatId !== chatId) {
      await sendMessage(
        chatId,
        "⏳ Another session is being processed. Please wait for the current request to finish and try again.",
      );
      return;
    }
    const previousChatId = activeChatId;
    activeChatId = chatId;
    accumulators.set(chatId, "");
    thinkingPreviews.beginTurn(chatId);

    // Create a promise that resolves when result/error event arrives
    const resultPromise = new Promise<void>((resolve) => {
      resultResolvers.set(chatId, resolve);
    });

    try {
      await sendChatAction(chatId, "typing");
      const params: Record<string, unknown> = { prompt: text };
      if (attachments && attachments.length > 0) {
        params.attachments = attachments;
      }
      await ipcClient.request("submitMessage", params);
      // Backstop (audit F2): the RPC response is the authoritative
      // end-of-turn signal server-side. Resolve any still-pending result
      // resolver here so the queue can never wedge waiting for a terminal
      // stream/event that was dropped or lost.
      const backstop = resultResolvers.get(chatId);
      if (backstop) {
        resultResolvers.delete(chatId);
        thinkingPreviews.endTurn(chatId);
        backstop();
      }
      // Wait for the stream to complete (result or error event)
      await resultPromise;
    } catch (err: any) {
      const msg = err.message || "";
      if (msg.includes("session busy")) {
        // -32001: another client is submitting a message
        try {
          await sendMessage(
            chatId,
            "⏳ Session busy — another client is submitting a message. Please try again later.",
          );
        } catch {}
      } else {
        logger.error(`submitMessage error for chat ${chatId}: ${msg}`);
        try {
          await sendMessage(chatId, `❌ ${msg}`);
        } catch {}
      }
      // Clean up in case result never came
      accumulators.delete(chatId);
      thinkingAccumulators.delete(chatId);
      resultResolvers.delete(chatId);
      thinkingPreviews.endTurn(chatId);
    }

    // Restore, don't null: an outer turn may still be streaming its events.
    activeChatId = previousChatId;
    retryWaitingChats();
  }

  // ── Process queue for a chat ──
  async function processQueue(chatId: number): Promise<void> {
    if (chatQueue.isProcessing(chatId)) return;
    chatQueue.startProcessing(chatId);
    try {
      while (chatQueue.hasQueued(chatId)) {
        // Peek first: only remove the item once the slot is actually free, so
        // a busy chat's message is retried instead of silently dropped (#471).
        const text = chatQueue.peek(chatId);
        if (!text) break;
        if (activeChatId !== null && activeChatId !== chatId) {
          waitingChats.add(chatId);
          break;
        }
        const attachments = pendingAttachments.get(chatId);
        chatQueue.dequeue(chatId);
        pendingAttachments.delete(chatId);
        await processMessage(chatId, text, attachments);
      }
    } finally {
      chatQueue.finishProcessing(chatId);
    }
  }

  /** Enqueue with a length cap and an explicit notice when full (#471). */
  function enqueueWithCap(
    chatId: number,
    text: string,
    attachments?: Record<string, unknown>[],
  ): boolean {
    if (chatQueue.length(chatId) >= MAX_QUEUE_LENGTH) {
      void sendMessage(
        chatId,
        `⏳ Queue is full (${MAX_QUEUE_LENGTH} pending messages). Please wait before sending more.`,
      );
      return false;
    }
    chatQueue.enqueue(chatId, text);
    if (attachments && attachments.length > 0) {
      pendingAttachments.set(chatId, attachments);
    }
    return true;
  }

  /** Retry chats that were skipped while another turn held the slot. */
  function retryWaitingChats(): void {
    if (waitingChats.size === 0) return;
    const waiters = [...waitingChats];
    waitingChats.clear();
    for (const id of waiters) {
      if (chatQueue.hasQueued(id)) void processQueue(id);
    }
  }

  // ── Bot message handler ──
  bot.on("message", async (ctx: Context) => {
    const msg = ctx.message;
    if (!msg) return;
    const chatId = msg.chat.id;

    // Allowlist is validated at startup; reject every non-member.
    if (!isAllowedChat(chatId, config.allowedChatIds)) {
      logger.info(`Rejected: chat ${chatId}`);
      return;
    }
    // Sender allowlist (#469): chat membership alone is not authorization —
    // in a group every member (and invitee) used to inherit full control.
    const senderId = msg.from?.id;
    if (!isAllowedSender(senderId, config.allowedUserIds)) {
      logger.info(
        `Rejected: user ${senderId} in chat ${chatId} (not on allowedUserIds)`,
      );
      return;
    }

    // ── Handle document uploads (PDF, DOCX) ──
    if (msg.document) {
      const doc = msg.document;
      const fileName = doc.file_name || "unknown";
      const mimeType = doc.mime_type || "application/octet-stream";
      const caption = msg.caption || `Please analyze this file: ${fileName}`;

      try {
        await sendMessage(chatId, `📄 Processing file: ${fileName}...`);
        const fileLink = await getFileLink(doc.file_id);
        const resp = await telegramFetch(fileLink);
        const buffer = Buffer.from(await resp.arrayBuffer());

        // Route B: try native document block (PDF only)
        const docBlock = buildDocumentBlock(buffer, mimeType);
        if (docBlock) {
          // Send as attachment for native API support
          if (!enqueueWithCap(chatId, caption, [docBlock])) return;
          if (!chatQueue.isProcessing(chatId)) {
            processQueue(chatId);
          }
          return;
        }

        // Route A: extract text for non-PDF or as fallback
        const parsed = await parseDocument(buffer, mimeType, fileName);
        if (parsed.error) {
          await sendMessage(chatId, `❌ ${parsed.error}`);
          return;
        }
        if (!parsed.text.trim()) {
          await sendMessage(
            chatId,
            "⚠️ File content is empty or no text could be extracted.",
          );
          return;
        }

        // Truncate if too large (keep ~100k chars to stay within context limits)
        const maxChars = 100_000;
        let docText = parsed.text;
        if (docText.length > maxChars) {
          docText =
            docText.slice(0, maxChars) +
            `\n\n[... document truncated, ${parsed.text.length} characters total]`;
        }

        const prompt = `[File: ${fileName}${parsed.pageCount ? ` (${parsed.pageCount} pages)` : ""}]\n\n${docText}\n\n---\n${caption}`;
        if (!enqueueWithCap(chatId, prompt)) return;
        if (!chatQueue.isProcessing(chatId)) {
          processQueue(chatId);
        }
      } catch (err: any) {
        logger.error(`Document processing error: ${err.message}`);
        try {
          await sendMessage(
            chatId,
            `❌ File processing failed: ${err.message}`,
          );
        } catch {}
      }
      return;
    }

    // ── Handle photo uploads ──
    if (msg.photo && msg.photo.length > 0) {
      const photo = msg.photo[msg.photo.length - 1]; // highest resolution
      const caption = msg.caption || "Please describe this image";

      try {
        await sendMessage(chatId, "🖼️ Processing image...");
        const fileLink = await getFileLink(photo.file_id);
        const resp = await telegramFetch(fileLink);
        const buffer = Buffer.from(await resp.arrayBuffer());

        // Detect mime type from file extension
        const ext = fileLink.split(".").pop()?.toLowerCase() || "jpg";
        const mimeMap: Record<string, string> = {
          jpg: "image/jpeg",
          jpeg: "image/jpeg",
          png: "image/png",
          gif: "image/gif",
          webp: "image/webp",
        };
        const mimeType = mimeMap[ext] || "image/jpeg";

        const imageBlock = buildImageBlock(buffer, mimeType);
        if (!enqueueWithCap(chatId, caption, [imageBlock])) return;
        if (!chatQueue.isProcessing(chatId)) {
          processQueue(chatId);
        }
      } catch (err: any) {
        logger.error(`Photo processing error: ${err.message}`);
        try {
          await sendMessage(
            chatId,
            `❌ Image processing failed: ${err.message}`,
          );
        } catch {}
      }
      return;
    }

    // ── Handle text messages ──
    if (!msg.text) return;

    // ── Permission reply fallback (before command routing) ──
    // A decision keyword only counts while a prompt is pending in this chat;
    // right after a request resolved it is acknowledged as a late reply so it
    // never leaks into the model as a chat prompt; anything else falls
    // through to commands/chat as usual.
    const permissionDecision = parsePermissionReply(msg.text);
    if (permissionDecision) {
      const pendingAsk = permissionManager.get(chatId);
      if (pendingAsk) {
        // Approval is bound to the prompt (#469 finding 2): a keyword
        // counts only as a REPLY to the prompt message, so a forwarded
        // "yes" or a conversational "yes, do that" cannot silently resolve
        // a request the sender was never shown. The request stays pending
        // and times out to deny.
        const repliedToPrompt =
          pendingAsk.message_id !== undefined &&
          msg.reply_to_message?.message_id === pendingAsk.message_id;
        if (!repliedToPrompt) {
          logger.info(
            `Permission keyword ignored: not a reply to prompt ${pendingAsk.message_id} in chat ${chatId}`,
          );
          return;
        }
        const outcome = await applyPermissionDecision(
          chatId,
          permissionDecision,
        );
        await sendMessage(
          chatId,
          outcome === "applied"
            ? "✅ Processed."
            : "⚠️ This request has expired.",
        );
        return;
      }
      if (permissionManager.isRecentlyResolved(chatId)) {
        await sendMessage(chatId, LATE_PERMISSION_ACK);
        return;
      }
    }

    // Command routing
    const parsed = parseCommand(msg.text);
    if (parsed && isRegisteredCommand(msg.text)) {
      // Privileged commands require a direct message (#469 finding 3):
      // trust grants, configuration, tasks, teams and cron persist durable
      // daemon state, and in a group chat that collapses authorization to
      // "anyone in the room".
      if (
        !isPrivilegedCommandAllowed(parsed.command, msg.chat.type === "private")
      ) {
        logger.info(
          `Refused privileged command ${parsed.command} in non-DM chat ${chatId} (user ${senderId})`,
        );
        await sendMessage(
          chatId,
          `🔒 /${parsed.command.replace(/^\//, "")} is only available in a direct message with the bot (durable-state command, #469).`,
        );
        return;
      }
      // Audit durable-state mutations with the granting identity (#469).
      if (parsed.command === "/trust" || parsed.command === "/config") {
        logger.info(
          `[audit] ${parsed.command} by user=${senderId} chat=${chatId}: ${parsed.args}`,
        );
      }
      const handler = commandHandlers[parsed.command];
      if (handler) {
        try {
          const result = await handler(parsed.args, chatId);
          if (result) {
            const chunks = splitMessage(result, MAX_TG_MSG);
            for (const chunk of chunks) {
              await sendMessage(chatId, chunk);
            }
          }
        } catch (err) {
          await sendMessage(chatId, formatError(err));
        }
        return;
      }
    }

    // Unregistered commands and regular messages → enqueue for AI
    if (!enqueueWithCap(chatId, msg.text)) return;
    if (!chatQueue.isProcessing(chatId)) {
      processQueue(chatId);
    }
  });

  // ── Permission inline-button callbacks ──
  // callback_data carries the decision only ("perm:allow" / "perm:always" /
  // "perm:deny") — the pending request is looked up per chat, keeping the
  // payload far below Telegram's 64-byte callback_data cap.
  bot.on("callback_query", async (ctx: Context) => {
    const cq = ctx.callbackQuery as
      | {
          data?: string;
          from?: { id?: number };
          message?: { message_id?: number; chat?: { id?: number } };
        }
      | undefined;
    try {
      const decisions: Record<string, PermissionDecision> = {
        "perm:allow": "allow",
        "perm:always": "allow_always",
        "perm:deny": "deny",
      };
      const decision = cq?.data ? decisions[cq.data] : undefined;
      const chatId = cq?.message?.chat?.id;
      if (!decision || chatId === undefined) {
        await ctx.answerCallbackQuery({ text: "Invalid request" });
        return;
      }
      // Chat allowlist (validated at startup) plus the #469 sender
      // allowlist: a member who may not drive the daemon may not approve
      // its tool calls either.
      if (!isAllowedChat(chatId, config.allowedChatIds)) {
        await ctx.answerCallbackQuery({ text: "Unauthorized chat" });
        return;
      }
      const callbackSenderId = cq?.from?.id;
      if (!isAllowedSender(callbackSenderId, config.allowedUserIds)) {
        logger.info(
          `Rejected permission callback: user ${callbackSenderId} in chat ${chatId}`,
        );
        await ctx.answerCallbackQuery({ text: "Unauthorized user" });
        return;
      }
      const outcome = await applyPermissionDecision(chatId, decision);
      await ctx.answerCallbackQuery({
        text:
          outcome === "applied"
            ? "Processed"
            : outcome === "stale"
              ? "This request has expired"
              : "No pending request",
      });
    } catch (err) {
      logger.debug(
        `Failed to process permission callback: ${err instanceof Error ? err.message : String(err)}`,
      );
      try {
        await ctx.answerCallbackQuery({ text: "Failed to process" });
      } catch (cbErr) {
        logger.debug(
          `Failed to answer callback query: ${cbErr instanceof Error ? cbErr.message : String(cbErr)}`,
        );
      }
    }
  });

  // ── Graceful shutdown ──
  const shutdown = (signal: string) => {
    logger.info(`Shutdown (${signal})`);
    permissionManager.cleanup();
    escalationPush?.stop();
    bot.stop();
    // Control first: the main client's onDisconnect handler exits the
    // process and would skip this cleanup.
    control.close().catch(() => {});
    ipcClient.disconnect().catch(() => {});
    try {
      fs.unlinkSync(PID_FILE);
    } catch {}
    process.exit(0);
  };
  process.on("SIGTERM", () => shutdown("SIGTERM"));
  process.on("SIGINT", () => shutdown("SIGINT"));

  logger.info("Telegram Gateway ready.");
  await run(bot);
}

// Only auto-start when executed directly (npm start / tsx src/gateway.ts).
// When imported as a module — e.g. by the unit tests — main() must not run.
// Node resolves ESM module URLs through symlinks, so argv[1] is realpathed
// before the comparison or a symlinked install root silently skips main().
function entryFileUrl(entryPath: string): string {
  try {
    return pathToFileURL(fs.realpathSync(entryPath)).href;
  } catch {
    return pathToFileURL(entryPath).href;
  }
}

const invokedDirectly =
  !!process.argv[1] &&
  import.meta.url === entryFileUrl(process.argv[1]) &&
  !process.env.NODE_TEST_CONTEXT;
if (invokedDirectly) {
  main().catch((err) => {
    logger.error(`Gateway failed: ${err.message}`);
    process.exit(1);
  });
}

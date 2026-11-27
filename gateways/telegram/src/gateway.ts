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
import { isOwnStreamEvent, sanitizeTelegramHtml } from "kervan-ipc/gateway";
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
  toTelegramMenuCommands,
  type SessionState,
} from "./commands.js";
import { splitMessage } from "./messageSplitter.js";
import {
  isAllowedChat,
  isAllowedSender,
  isPromptBoundReply,
  warnIfGroupWithoutSenderAllowlist,
} from "./authorization.js";
import {
  LATE_PERMISSION_ACK,
  TelegramPermissionManager,
  buildPermissionKeyboard,
  formatPermissionRequest,
  parsePermissionReply,
  type PermissionDecision,
} from "./permission.js";
import { loadConfig, kervanHomeOpt } from "./config.js";
import { recordPidFile, requirePidFile, unlinkPidFile } from "./stateRoot.js";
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
import {
  markdownToTelegramHtml,
  extractBase64Images,
  telegramHtmlToPlain,
} from "./media.js";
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

const MAX_TG_MSG = 4096;
/** Characters of thinking text / tool input shown as a preview. */
const PREVIEW_CHARS = 200;
/** Hard cap on queued messages per chat; over-cap messages get a clear notice. */
const MAX_QUEUE_LENGTH = 5;
/** Characters of tool output kept in error notifications. */
const TOOL_OUTPUT_PREVIEW_CHARS = 500;
/** Telegram Bot API file download cap (20 MiB). */
export const DEFAULT_TELEGRAM_MAX_MEDIA_BYTES = 20 * 1024 * 1024;
/** Bounded timeout for Telegram file downloads. */
export const DEFAULT_TELEGRAM_DOWNLOAD_TIMEOUT_MS = 30_000;

/** Replace all occurrences of the bot token in an error/log string. */
export function redactTelegramToken(text: string, token: string): string {
  if (!token) return text;
  return text.split(token).join("[REDACTED]");
}

/**
 * Download a Telegram file with a timeout and streaming byte cap so an
 * oversized or stalled response cannot exhaust memory or hang the gateway.
 */
export async function downloadTelegramFile(
  url: string,
  options: {
    fetchFn: typeof fetch;
    maxBytes?: number;
    timeoutMs?: number;
    declaredSize?: number;
    token?: string;
  },
): Promise<Buffer> {
  const maxBytes = options.maxBytes ?? DEFAULT_TELEGRAM_MAX_MEDIA_BYTES;
  const timeoutMs = options.timeoutMs ?? DEFAULT_TELEGRAM_DOWNLOAD_TIMEOUT_MS;
  if (
    typeof options.declaredSize === "number" &&
    options.declaredSize > maxBytes
  ) {
    throw new Error(
      `File too large: ${options.declaredSize} bytes (max ${maxBytes} bytes)`,
    );
  }

  const resp = await options.fetchFn(url, {
    signal: AbortSignal.timeout(timeoutMs),
  });
  if (!resp.ok) {
    throw new Error(`Download failed (HTTP ${resp.status} ${resp.statusText})`);
  }
  const contentLengthHeader = resp.headers?.get?.("content-length");
  if (contentLengthHeader) {
    const contentLength = Number(contentLengthHeader);
    if (Number.isFinite(contentLength) && contentLength > maxBytes) {
      await resp.body?.cancel?.().catch(() => {});
      throw new Error(
        `File too large: ${contentLength} bytes (max ${maxBytes} bytes)`,
      );
    }
  }

  if (resp.body && typeof resp.body.getReader === "function") {
    const reader = resp.body.getReader();
    const chunks: Buffer[] = [];
    let total = 0;
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (!value) continue;
        const buf = Buffer.from(value);
        total += buf.length;
        if (total > maxBytes) {
          await reader.cancel().catch(() => {});
          throw new Error(`File too large: exceeded max ${maxBytes} bytes`);
        }
        chunks.push(buf);
      }
    } finally {
      reader.releaseLock();
    }
    return Buffer.concat(chunks, total);
  }

  const buffer = Buffer.from(await resp.arrayBuffer());
  if (buffer.length > maxBytes) {
    throw new Error(
      `File too large: ${buffer.length} bytes (max ${maxBytes} bytes)`,
    );
  }
  return buffer;
}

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
      if (deps.mode === "capped") sentThisTurn.add(chatId);
      deps.clearAccumulator(chatId); // Claim budget before network I/O (#677).
      try {
        await deps.sendMessage(
          chatId,
          `💭 <i>Thought (${thinkLen}tok)</i>\n<blockquote>${preview.replace(/</g, "&lt;").replace(/>/g, "&gt;")}</blockquote>`,
          { parse_mode: "HTML" },
        );
      } catch {}
    },
  };
}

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
  warnIfGroupWithoutSenderAllowlist(
    config.allowedUserIds,
    config.allowedChatIds,
    (m) => logger.warn(m),
  );

  logger.info("Kervan Telegram Gateway starting (daemon mode)...");

  // ── Egress proxy (fail fast, before any connection is made) ──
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
  let ownClientId: number | null = null;
  try {
    const conn = await connectToDaemon();
    ipcClient = conn.client;
    daemonInfo = conn.info;
    daemonConnector = conn.connector;
    sessionState = conn.sessionState;
    ownClientId = conn.clientId;
    logger.info(
      ownClientId !== null
        ? `Ownership gate ACTIVE (client_id=${ownClientId})`
        : "Ownership gate INACTIVE (legacy daemon, no client_id)",
    );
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

    try {
      await bot.api.setMyCommands({
        commands: toTelegramMenuCommands(COMMAND_REGISTRY),
      });
    } catch (err: any) {
      logger.warn(`Failed to update command menu: ${err.message}`);
    }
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
  let escalationPush: EscalationPushHandle | null = null;
  const escalationChatId = resolveEscalationChat(config);
  if (escalationChatId === null) {
    logger.warn(
      "No escalation chat resolved; mailbox escalations stay feed-only.",
    );
  } else {
    escalationPush = startEscalationPush({
      kervanHome: kervanHomeOpt(),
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
  recordPidFile(pidData);

  // ── Per-chat state ──
  const chatQueue = new ChatQueue();
  const accumulators = new Map<number, string>();
  const thinkingAccumulators = new Map<number, string>();
  const resultResolvers = new Map<number, () => void>();
  const thinkingPreviews = createThinkingPreviewFlusher({
    mode: THINKING_PREVIEW_MODE,
    sendMessage,
    hasPendingResolver: (chatId) => resultResolvers.has(chatId),
    clearAccumulator: (chatId) => {
      thinkingAccumulators.delete(chatId);
    },
  });
  let activeChatId: number | null = null;
  const waitingChats = new Set<number>();

  // ── Permission prompt state ──
  const permissionManager = new TelegramPermissionManager();

  /**
   * Apply a user's decision to the chat's pending permission request: clear
   * the pending entry, forward the decision via the control channel (the
   * daemon's main loop is parked mid-turn), and replace the prompt message.
   * `resolvePending` performs the decision RPC and stamps the late-reply
   * grace window; the pending shape was captured first so the prompt
   * message can still be replaced when delivery reports the gate was
   * handled elsewhere.
   */
  async function applyPermissionDecision(
    chatId: number,
    decision: PermissionDecision,
  ): Promise<"none" | "applied" | "stale"> {
    const pending = permissionManager.getPending(chatId);
    if (!pending) return "none";
    const result = await permissionManager.resolvePending(
      chatId,
      decision,
      control,
    );
    const delivered = result?.delivered === true;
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
    if (!isOwnStreamEvent(params, ownClientId)) return;
    const event = params as Record<string, unknown>;
    const chatId = activeChatId;
    if (chatId === null) return;

    switch (event.type) {
      case "assistant_chunk": {
        const content = (event as { content: string }).content || "";
        const current = accumulators.get(chatId) ?? "";
        accumulators.set(chatId, current + content);
        await thinkingPreviews.flush(chatId, thinkingAccumulators.get(chatId));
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
        } catch (err) {
          logger.debug(
            `Failed to send tool-use notice: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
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
        const timeoutSecs = Math.max(1, pr.ask_timeout_secs ?? 300);
        // Register even when the prompt send fails: skipping registration
        // parked the turn until the daemon's auto-deny AND let a later
        // "yes" reply leak into the model as a chat prompt. With no
        // registered message_id the reply-binding check simply ignores
        // unbound keywords, and the expiry deny below still fires.
        let sentMessageId: number | undefined;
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
          sentMessageId = (sent as { message_id?: number })?.message_id;
        } catch (err) {
          logger.error(
            `Failed to send permission prompt: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
        permissionManager.registerPending(
          chatId,
          {
            tool_use_id: pr.tool_use_id || "",
            tool_name: pr.tool_name || "unknown",
            message_id: sentMessageId,
          },
          async (cid, toolUseId, reason) => {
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
          } catch (err) {
            logger.debug(
              `Failed to send tool-error notice: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        } else {
          const outputStr =
            typeof tr.output === "string"
              ? tr.output
              : JSON.stringify(tr.output ?? "");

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
        // Signal completion up-front so subsequent turns are never clobbered (#532)
        resultResolvers.delete(chatId);
        thinkingPreviews.endTurn(chatId);
        try {
          await sendMessage(
            chatId,
            `❌ [${err.code || "ERROR"}] ${err.message || "Unknown error"}`,
          );
        } catch {}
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
        // Capture and delete state owned by this turn up-front BEFORE awaiting network I/O (#532)
        resultResolvers.delete(chatId);
        const accumulated = accumulators.get(chatId) ?? "";
        accumulators.delete(chatId);
        thinkingAccumulators.delete(chatId);
        thinkingPreviews.endTurn(chatId);

        try {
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
        } finally {
          resolver();
        }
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
    unlinkPidFile();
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
      unlinkPidFile();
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
        const item = chatQueue.peek(chatId);
        if (!item) break;
        if (activeChatId !== null && activeChatId !== chatId) {
          waitingChats.add(chatId);
          break;
        }
        chatQueue.dequeue(chatId);
        const text = typeof item === "string" ? item : item.text;
        const attachments =
          typeof item === "string" ? undefined : item.attachments;
        await processMessage(chatId, text, attachments);
      }
    } finally {
      chatQueue.finishProcessing(chatId);
    }
  }

  /** Enqueue with a length cap and an explicit notice when full (#471, #532). */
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
    chatQueue.enqueue(chatId, { text, attachments });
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
    const senderId = msg.from?.id;
    if (!isAllowedSender(senderId, config.allowedUserIds)) {
      logger.info(`Rejected: user ${senderId} in chat ${chatId}`);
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
        const buffer = await downloadTelegramFile(fileLink, {
          fetchFn: telegramFetch,
          declaredSize: doc.file_size,
          token: config.token,
        });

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
        const safeMsg = redactTelegramToken(
          err?.message ?? String(err),
          config.token,
        );
        logger.error(`Document processing error: ${safeMsg}`);
        try {
          await sendMessage(chatId, `❌ File processing failed: ${safeMsg}`);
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
        const buffer = await downloadTelegramFile(fileLink, {
          fetchFn: telegramFetch,
          declaredSize: photo.file_size,
          token: config.token,
        });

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
        const safeMsg = redactTelegramToken(
          err?.message ?? String(err),
          config.token,
        );
        logger.error(`Photo processing error: ${safeMsg}`);
        try {
          await sendMessage(chatId, `❌ Image processing failed: ${safeMsg}`);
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
      const pendingAsk = permissionManager.getPending(chatId);
      if (pendingAsk) {
        if (
          !isPromptBoundReply(
            pendingAsk.message_id,
            msg.reply_to_message?.message_id,
          )
        ) {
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
      if (parsed.command === "/trust" || parsed.command === "/config") {
        logger.info(
          `[audit] ${parsed.command} by user=${senderId} chat=${chatId}: ${parsed.args}`,
        );
      }
      const handler = commandHandlers[parsed.command];
      if (handler) {
        try {
          const auth = {
            isPrivateChat: msg.chat.type === "private",
            transport: "telegram",
            senderId: String(senderId),
          };
          const result = await handler(parsed.args, chatId, auth);
          if (result) {
            // Sanitize before splitting so escaping counts toward the
            // 4096-char cap; daemon text that smuggled in tags renders
            // literally instead of as live markup. Fall back to plain text
            // per chunk if a split still lands inside a tag.
            const html = sanitizeTelegramHtml(result);
            for (const chunk of splitMessage(html, MAX_TG_MSG)) {
              try {
                await sendMessage(chatId, chunk, { parse_mode: "HTML" });
              } catch {
                await sendMessage(chatId, telegramHtmlToPlain(chunk));
              }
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

      if (!isAllowedChat(chatId, config.allowedChatIds)) {
        await ctx.answerCallbackQuery({ text: "Unauthorized chat" });
        return;
      }
      if (!isAllowedSender(cq?.from?.id, config.allowedUserIds)) {
        logger.info(
          `Rejected permission callback: user ${cq?.from?.id} in chat ${chatId}`,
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
    unlinkPidFile();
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
  requirePidFile(); // no state root: nowhere for the pid/feed, so refuse (#669)
  main().catch((err) => {
    logger.error(`Gateway failed: ${err.message}`);
    process.exit(1);
  });
}

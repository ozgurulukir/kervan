#!/usr/bin/env tsx
/**
 * Kervan Feishu Gateway — bridges Feishu IM and Kervan daemon.
 *
 * Features:
 *   - Slash commands (/help, /status, /git, /tools, etc.)
 *   - Structured logging with levels, timestamps, and file output
 *   - PID file for daemon management
 *   - Long-connection event subscription via lark-cli
 *
 * Architecture:
 *   lark-cli event consume (NDJSON stdout) → gateway.ts → Unix Socket → daemon
 *   daemon stream/event → Unix Socket → gateway.ts → lark-cli messages-send
 *
 * IPC protocol (same as WhatsApp/Telegram gateways):
 *   Request:  submitMessage { prompt, uuid }
 *   Notify:   stream/event { type: assistant_chunk | tool_use | tool_result | result | error }
 *   Commands: direct JSON-RPC to daemon (compact, listTools, etc.)
 */

import { spawn, ChildProcess } from "child_process";
import * as fs from "fs";
import * as path from "path";
import * as readline from "readline";
import { randomUUID } from "crypto";
import { pathToFileURL } from "url";
import { createDaemonConnector, type DaemonInfo } from "./daemon.js";
import {
  IpcClient,
  attachControlChannel,
  buildDaemonInitParams,
  type ControlChannel,
} from "kervan-ipc";
import {
  isWorkspaceUntrustedError,
  workspaceUntrustedMessage,
} from "kervan-ipc/trust";
import { loadConfig } from "kervan-ipc/config";
import { logFilePath, pidFilePath, requireStateRoot } from "./stateRoot.js";
import { TurnSession, type TurnEvent } from "kervan-ipc/gateway";
import { isAllowedChat, isAllowedSender } from "./authorization.js";
import { loadFeishuSenderPolicy, requireSenderPolicy } from "./senderPolicy.js";
import { installFeishuErrorHandlers } from "./processHandlers.js";
import { reconnectToDaemon } from "./reconnect.js";
import { logger, setLogLevel, setLogFile } from "./log.js";
import {
  parseCommand,
  isRegisteredCommand,
  dispatchCommand,
  COMMAND_REGISTRY,
  setDaemonInfo,
  setDaemonMetrics,
  setGatewayInfo,
  formatHelp,
} from "./commands.js";
import { formatForFeishu, splitMessage } from "./formatter.js";
import {
  LATE_PERMISSION_ACK,
  PermissionManager,
  buildPermissionCard,
  formatPermissionRequest,
  parseCardAction,
  type PermissionDecision,
} from "./permission.js";

// ── Types ──────────────────────────────────────────────────────────────────

interface FeishuEvent {
  chat_id: string;
  chat_type: "p2p" | "group";
  content: string;
  sender_id: string;
  message_id: string;
  message_type: string;
  event_id: string;
  create_time: string;
  timestamp: string;
  type: string;
}

interface StreamEvent {
  type: string;
  content?: string;
  tool_name?: string;
  tool_use_id?: string;
  input?: unknown;
  is_error?: boolean;
  output?: unknown;
  message?: string;
}

// ── Config ─────────────────────────────────────────────────────────────────

// This deployment's bot identity, used to ignore message echoes. Override via
// env when pointing the gateway at a different Feishu app.
const BOT_OPEN_ID =
  process.env.KERVAN_FEISHU_BOT_OPEN_ID ??
  "ou_0c3d070e43739551854de5a3b546e821";
/** Characters of auxiliary text (stderr, JSON payload) kept in messages. */
const PREVIEW_CHARS = 200;
/** Characters of tool output kept in error notifications. */
const TOOL_OUTPUT_PREVIEW_CHARS = 500;
// Resolved once per process (#669). `null` means no state root: the gateway
// refuses to start rather than writing a pid/log into `/tmp` or the cwd.
const PID_FILE = pidFilePath();
const LOG_FILE = logFilePath();

function loadAllowedChatIds(): string[] {
  try {
    const cfg = loadConfig();
    return cfg.feishu?.allowedChatIds ?? [];
  } catch {
    return [];
  }
}

// Parse CLI flags
const args = process.argv.slice(2);
const FLAGS = {
  debug: args.includes("--debug") || args.includes("-d"),
  daemon: args.includes("--daemon"),
  help: args.includes("--help") || args.includes("-h"),
};

// ── PID file management ────────────────────────────────────────────────────

function writePidFile(): void {
  if (!PID_FILE) return; // unreachable: requireStateRoot() runs before main()
  try {
    fs.mkdirSync(path.dirname(PID_FILE), { recursive: true });
    fs.writeFileSync(PID_FILE, String(process.pid));
    logger.info(`PID file written: ${PID_FILE}`);
  } catch (e: any) {
    logger.error(`Failed to write PID file: ${e.message}`);
  }
}

function removePidFile(): void {
  if (!PID_FILE) return;
  try {
    if (fs.existsSync(PID_FILE)) {
      fs.unlinkSync(PID_FILE);
      logger.info(`PID file removed: ${PID_FILE}`);
    }
  } catch {}
}

// ── Subprocess: lark-cli message sender ───────────────────────────────────

export const LARK_CLI_SEND_TIMEOUT_MS = 30_000;

export function runLarkCliSend(
  args: string[],
  label: string,
  options?: { timeoutMs?: number; spawnFn?: typeof spawn },
): Promise<void> {
  const timeoutMs = options?.timeoutMs ?? LARK_CLI_SEND_TIMEOUT_MS;
  const spawnFn = options?.spawnFn ?? spawn;
  return new Promise((resolve, reject) => {
    const proc = spawnFn("lark-cli", args, {
      stdio: ["ignore", "ignore", "pipe"],
    });
    let stderr = "";
    let settled = false;
    const finish = (err?: Error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (err) reject(err);
      else resolve();
    };
    const timer = setTimeout(() => {
      try {
        proc.kill("SIGKILL");
      } catch {}
      finish(new Error(`${label} timed out after ${timeoutMs}ms`));
    }, timeoutMs);
    timer.unref?.();

    proc.stderr?.on("data", (d: Buffer) => {
      if (stderr.length < PREVIEW_CHARS) {
        stderr += d.toString().slice(0, PREVIEW_CHARS - stderr.length);
      }
    });
    proc.on("close", (code) => {
      if (code === 0) finish();
      else
        finish(
          new Error(
            `${label} exited ${code}: ${stderr.slice(0, PREVIEW_CHARS)}`,
          ),
        );
    });
    proc.on("error", (err) => finish(err));
  });
}

function sendFeishuMessage(
  chatId: string,
  text: string,
  useMarkdown: boolean = false,
): Promise<void> {
  const args = ["im", "+messages-send", "--as", "bot", "--chat-id", chatId];
  if (useMarkdown) {
    args.push("--markdown", text);
  } else {
    args.push("--text", text);
  }
  return runLarkCliSend(args, "messages-send");
}

/** Send an interactive card (permission prompts) as raw card JSON. */
function sendFeishuCard(
  chatId: string,
  card: Record<string, unknown>,
): Promise<void> {
  const args = [
    "im",
    "+messages-send",
    "--as",
    "bot",
    "--chat-id",
    chatId,
    "--msg-type",
    "interactive",
    "--content",
    JSON.stringify(card),
  ];
  return runLarkCliSend(args, "card send");
}

/**
 * Verify the installed lark-cli supports consuming card.action.trigger
 * events before wiring buttons into prompts. On an unsupported CLI the
 * gateway runs text-only (reply keywords), never sending cards whose
 * clicks it could not receive.
 */
function probeCardActionSupport(): Promise<boolean> {
  return new Promise((resolve) => {
    const proc = spawn(
      "lark-cli",
      ["event", "consume", "card.action.trigger", "--as", "bot", "--dry-run"],
      { stdio: ["ignore", "ignore", "pipe"] },
    );
    const timer = setTimeout(() => {
      proc.kill("SIGKILL");
      resolve(false);
    }, 15_000);
    timer.unref();
    proc.on("close", (code) => {
      clearTimeout(timer);
      resolve(code === 0);
    });
    proc.on("error", () => {
      clearTimeout(timer);
      resolve(false);
    });
  });
}

/** Spawn the card.action.trigger event consumer (NDJSON stdout). */
function startCardActionConsumer(): ChildProcess {
  return spawn(
    "lark-cli",
    ["event", "consume", "card.action.trigger", "--as", "bot"],
    { stdio: ["pipe", "pipe", "pipe"] },
  );
}

// ── Message splitting for Feishu length limit ──────────────────────────────

export type FeishuSender = (
  chatId: string,
  text: string,
  markdown?: boolean,
) => Promise<void>;

/** Continuation budget: one pathological tool result must not flood the chat. */
export const FEISHU_MAX_REPLY_CHUNKS = 20;

export async function sendReply(
  chatId: string,
  text: string,
  sender: FeishuSender = sendFeishuMessage,
): Promise<void> {
  const formatted = formatForFeishu(text);
  const all = splitMessage(formatted);
  const chunks = all.slice(0, FEISHU_MAX_REPLY_CHUNKS);
  for (const chunk of chunks) {
    await sender(chatId, chunk, true); // use --markdown
  }
  if (all.length > chunks.length) {
    await sender(
      chatId,
      `… reply truncated after ${FEISHU_MAX_REPLY_CHUNKS} messages …`,
      true,
    );
  }
}

/**
 * Send a plain-text notification (for tool/error messages, not AI output).
 */
export async function sendPlainReply(
  chatId: string,
  text: string,
  sender: FeishuSender = sendFeishuMessage,
): Promise<void> {
  const chunks = splitMessage(text);
  for (const chunk of chunks) {
    await sender(chatId, chunk, false); // use --text
  }
}

export function parseCardActionLine(
  line: string,
  allowlist: string[],
  userAllowlist?: string[],
  allowAnySender = false,
): {
  chatId: string;
  decision: "allow" | "allow_always" | "deny";
  senderId?: string;
} | null {
  let raw: unknown;
  try {
    raw = JSON.parse(line.trim());
  } catch {
    return null;
  }
  const action = parseCardAction(raw);
  if (!action) {
    logger.debug(`Unrecognized card action event: ${line.slice(0, 300)}`);
    return null;
  }
  if (!isAllowedChat(action.chatId, allowlist)) {
    logger.warn(
      `Rejected card action from unallowlisted chat ${action.chatId}`,
    );
    return null;
  }
  if (!isAllowedSender(action.senderId, userAllowlist, allowAnySender)) {
    logger.warn(
      `Rejected card action from unallowlisted sender ${action.senderId}`,
    );
    return null;
  }
  return action;
}

export function parseIncomingEventLine(
  line: string,
  botOpenId: string,
  allowlist: string[],
  userAllowlist?: string[],
  allowAnySender = false,
): FeishuEvent | null {
  let raw: unknown;
  try {
    raw = JSON.parse(line.trim());
  } catch {
    return null;
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const event = raw as Partial<FeishuEvent>;
  if (
    event.type !== "im.message.receive_v1" ||
    typeof event.content !== "string" ||
    typeof event.chat_id !== "string" ||
    typeof event.sender_id !== "string" ||
    event.sender_id === botOpenId ||
    !event.content.trim()
  )
    return null;
  if (!isAllowedChat(event.chat_id, allowlist)) {
    logger.warn(`Rejected message from unallowlisted chat ${event.chat_id}`);
    return null;
  }
  if (!isAllowedSender(event.sender_id, userAllowlist, allowAnySender)) {
    logger.warn(
      `Rejected message from unallowlisted sender ${event.sender_id}`,
    );
    return null;
  }
  return event as FeishuEvent;
}

// ── Subprocess: lark-cli event consumer ───────────────────────────────────

function startEventConsumer(): ChildProcess {
  const proc = spawn(
    "lark-cli",
    ["event", "consume", "im.message.receive_v1", "--as", "bot"],
    { stdio: ["pipe", "pipe", "pipe"] },
  );
  proc.stdin!.on("error", () => {});
  proc.on("error", (err) => {
    logger.error(`lark-cli event consume spawn error: ${err.message}`);
    process.exit(1);
  });
  return proc;
}

// ── Daemon IPC bridge ──────────────────────────────────────────────────────

export class DaemonBridge {
  private client: IpcClient | null = null;
  private info: DaemonInfo | null = null;
  private connector = createDaemonConnector();
  private control: ControlChannel | null = null;

  // Turn concurrency lives in the shared SDK; this bridge adapts transport.
  private session = new TurnSession<string>({
    submit: (text) =>
      this.client!.request("submitMessage", {
        prompt: text,
        uuid: randomUUID(),
      }),
    flushNotifications: () =>
      this.client?.flushNotifications("stream/event") ?? Promise.resolve(),
    watchdogMs: 10 * 60 * 1000,
    // probeTimeoutMs is authoritative; 5_000 here is only a transport hint.
    isTurnBusy: async () => {
      const info = await this.control?.call("session.info", undefined, 5_000);
      return info?.turn_busy === true;
    },
    onEvent: (chatId, event) => this.handleGatewayEvent(chatId, event),
    onWatchdog: (chatId) => {
      logger.warn(`Turn for chat=${chatId} timed out — releasing slot`);
      // Best effort: abort the idle turn; late events could mislead (#617).
      void this.control?.request("abort").catch(() => {});
    },
  });
  private permissionManager = new PermissionManager();

  async connect(): Promise<void> {
    const sharedSessionId = "feishu";
    const { client, info, clientId } = await this.connector.discoverAndConnect(
      30_000,
      3_000,
      sharedSessionId,
    );
    this.client = client;
    this.info = info;
    this.session.setClientId(clientId ?? null);
    // A reconnect replaces the dropped connection's control channel; close
    // the stale one first so it cannot linger daemon-side.
    if (this.control) {
      await this.control.close().catch(() => {});
      this.control = null;
    }
    // Abort must not wait behind an in-flight turn on the serial main
    // connection — deliver it via the dedicated control channel, joining
    // the same session the main connection just initialized.
    this.control = await attachControlChannel({
      socketPath: info.socket,
      initParams: buildDaemonInitParams(info, sharedSessionId),
      fallbackClient: client,
    });
    // The main socket can drop while the control channel is being attached;
    // a dead client never fires onDisconnect again, so reporting success
    // would leave the gateway running with no disconnect detection.
    if (!client.connected) {
      throw new Error("Daemon connection dropped during connect setup");
    }
    setDaemonInfo({
      pid: info.pid,
      session_id: info.session_id,
      cwd: info.cwd,
    });
    setGatewayInfo({
      pid: process.pid,
      startTime: Date.now(),
      logFile: LOG_FILE ?? "",
      name: "Feishu",
    });
    logger.info(
      `Connected to daemon (pid=${info.pid}, session=${info.session_id}, cwd=${info.cwd})`,
    );

    client.onNotification("client_id_changed", (params: unknown) => {
      const next = (params as { client_id?: number })?.client_id ?? null;
      this.session.setClientId(next);
    });

    client.onNotification("stream/event", (params: unknown) => {
      this.handleStreamEvent(params);
    });
  }

  /** Feed an IPC stream/event into the shared turn session. */
  private handleStreamEvent(params: unknown): void {
    this.session.handleStreamEvent(params);
  }

  /**
   * Feishu-local handling of non-terminal stream events. Accumulation,
   * terminal correlation, the watchdog and the RPC backstop belong to
   * TurnSession; only transport notices and permission cards stay here.
   */
  private handleGatewayEvent(chatId: string, raw: TurnEvent): void {
    const event = raw as StreamEvent;
    switch (event.type) {
      case "assistant_chunk":
        return; // accumulated by TurnSession
      case "result":
        logger.info(`Interaction completed for chat=${chatId}`);
        return; // settled by TurnSession
      case "error":
        logger.error(`Interaction error: ${event.message || "unknown"}`);
        return; // settled by TurnSession
      case "tool_use": {
        const tn = event.tool_name || "?";
        logger.info(`Tool use: ${tn}`);
        sendFeishuMessage(chatId, `🔧 Using tool: ${tn}`).catch((err) => {
          logger.debug(
            `Failed to send tool_use notice: ${err instanceof Error ? err.message : String(err)}`,
          );
        });
        break;
      }
      case "permission_request": {
        const preview = JSON.stringify(event.input ?? {}).slice(
          0,
          PREVIEW_CHARS,
        );
        const toolName = event.tool_name || "unknown";
        logger.info(`Permission request: ${toolName} (${event.tool_use_id})`);
        // Mirror the daemon's exact auto-deny window for this ask (fallback
        // = the daemon default, for malformed/old-daemon events).
        const timeoutSecs = Math.max(
          1,
          (event as { ask_timeout_secs?: number }).ask_timeout_secs ?? 300,
        );
        // Resolved out-of-boundary target, when the prompt exists because of
        // one (the daemon's `target_path` event field).
        const targetPath = (event as { target_path?: string }).target_path;
        // Card-first (rich buttons); an older lark-cli that rejects
        // interactive content degrades to the plain-text prompt with the
        // same reply keywords.
        const promptSend: Promise<void> = cardActionSupport
          ? sendFeishuCard(
              chatId,
              buildPermissionCard(toolName, preview, timeoutSecs, targetPath),
            ).catch(() =>
              sendFeishuMessage(
                chatId,
                formatPermissionRequest(
                  toolName,
                  preview,
                  timeoutSecs,
                  targetPath,
                ),
              ),
            )
          : sendFeishuMessage(
              chatId,
              formatPermissionRequest(
                toolName,
                preview,
                timeoutSecs,
                targetPath,
              ),
            );
        // The rejection carries the lark-cli exit code + stderr — losing it
        // hides a broken send path, so log instead of discarding.
        promptSend.catch((err: unknown) => {
          logger.error(
            `Failed to send permission prompt: ${err instanceof Error ? err.message : String(err)}`,
          );
        });
        this.permissionManager.registerRequest(
          chatId,
          event.tool_use_id || "",
          toolName,
          (cid, toolUseId, reason) => {
            // Expiry/supersede must deny with the daemon so the parked turn
            // resumes. The daemon's own auto-deny always fires first (its
            // timer starts before ours), so `delivered` is usually false
            // here — notify the user for a real expiry regardless.
            this.control
              ?.request("permissionResponse", {
                tool_use_id: toolUseId,
                decision: "deny",
              })
              .catch((err: unknown) => {
                logger.error(
                  `Failed to deliver permission deny: ${err instanceof Error ? err.message : String(err)}`,
                );
              });
            if (reason === "timeout") {
              sendFeishuMessage(
                cid,
                "⏰ Permission request timed out, auto-denied.",
              ).catch((err: unknown) => {
                logger.error(
                  `Failed to send timeout notice: ${err instanceof Error ? err.message : String(err)}`,
                );
              });
            }
          },
          timeoutSecs * 1000,
        );
        break;
      }
      case "tool_result": {
        if (event.is_error) {
          const out =
            typeof event.output === "string"
              ? event.output
              : JSON.stringify(event.output);
          sendFeishuMessage(
            chatId,
            `⚠️ Tool error: ${out.slice(0, TOOL_OUTPUT_PREVIEW_CHARS)}`,
          ).catch((err: unknown) => {
            logger.error(
              `Failed to send tool-error notice: ${err instanceof Error ? err.message : String(err)}`,
            );
          });
        }
        break;
      }
    }
  }

  /**
   * Release an in-flight turn whose daemon vanished so the slot is reusable.
   * TurnSession settles the pending run (rejecting its awaiter) and clears
   * the watchdog; the reconnect loop then re-attaches a fresh connection.
   */
  resetForDaemonLoss(): void {
    this.session.dispose();
  }

  /** Submit a message to the daemon and wait for the shared session turn. */
  async submitMessage(chatId: string, text: string): Promise<string> {
    if (!this.client) throw new Error("Not connected to daemon");
    const result = await this.session.run(chatId, text);
    return result.text;
  }

  /** Send arbitrary JSON-RPC to daemon */
  async rpc<T = unknown>(
    method: string,
    params?: Record<string, unknown>,
  ): Promise<T> {
    if (!this.client) throw new Error("Not connected to daemon");
    return this.client.request<T>(method, params || {});
  }

  get daemonInfo(): DaemonInfo | null {
    return this.info;
  }
  get ipcClient(): IpcClient | null {
    return this.client;
  }
  get controlChannel(): ControlChannel | null {
    return this.control;
  }
  /**
   * Register a daemon-loss callback (IpcClient supports multiple handlers).
   * If the link already dropped before registration — connect() is followed
   * by multi-second setup awaits — invoke the handler immediately: a dead
   * client will never fire it.
   */
  onDisconnect(handler: () => void): void {
    if (!this.client) return;
    this.client.onDisconnect(handler);
    if (!this.client.connected) handler();
  }
  getReconnectCount(): number {
    return this.connector.reconnectCount;
  }
  getLastConnectAt(): Date | null {
    return this.connector.lastConnectAt;
  }
  get isProcessing(): boolean {
    return this.session.isProcessing;
  }

  /** Cancel turn timers on shutdown. */
  dispose(): void {
    this.session.dispose();
  }

  /** Public access for the standalone handleMessage interceptor. */
  get permissions(): PermissionManager {
    return this.permissionManager;
  }

  isCommandBusy(): boolean {
    // Some commands can run even while AI is processing
    return false;
  }
}

const bridge = new DaemonBridge();

/**
 * Whether the installed lark-cli can consume card.action.trigger events
 * (probed at startup). When false the gateway stays text-only: prompts are
 * sent as plain text so no buttons exist that we could never receive.
 */
let cardActionSupport = false;

/**
 * Handle a parsed card.action.trigger: resolve the chat's pending permission
 * request and acknowledge with a follow-up message. Stale clicks (already
 * timed out or answered elsewhere) get an "expired" ack instead.
 */
/** Acknowledgement text for a resolved permission request. */
function ackFor(decision: PermissionDecision): string {
  return decision === "allow"
    ? "✅ Allowed."
    : decision === "allow_always"
      ? "🔁 Allowed and remembered for this tool."
      : "❌ Denied.";
}

async function handleCardAction(
  chatId: string,
  decision: PermissionDecision,
): Promise<void> {
  const reply = await bridge.permissions.resolvePending(
    chatId,
    decision,
    bridge.controlChannel!,
  );
  if (!reply) {
    // Clicked a card whose prompt is no longer pending (e.g. superseded).
    await sendFeishuMessage(chatId, "⚠️ This request no longer exists.").catch(
      () => {},
    );
    return;
  }
  if (!reply.delivered) {
    await sendFeishuMessage(chatId, "⚠️ This request has expired.").catch(
      (err: unknown) => {
        logger.error(
          `Failed to send expiry notice: ${err instanceof Error ? err.message : String(err)}`,
        );
      },
    );
    return;
  }
  await sendFeishuMessage(chatId, ackFor(reply.decision)).catch(
    (err: unknown) => {
      logger.error(
        `Failed to send decision ack: ${err instanceof Error ? err.message : String(err)}`,
      );
    },
  );
}

// ── Message handling ───────────────────────────────────────────────────────

/**
 * Handle an incoming Feishu message event.
 *   - Slash commands → dispatch locally via commands.ts
 *   - Regular text → forward to daemon via submitMessage
 */
async function handleMessage(event: FeishuEvent): Promise<void> {
  const chatId = event.chat_id;
  const sender = event.sender_id;
  const text = event.content.trim();
  const chatLabel = event.chat_type === "p2p" ? "DM" : `group(${chatId})`;

  logger.info(`📩 message received in ${chatLabel} from ${sender}`);

  // ── Permission reply check (before commands and the busy bounce) ──
  // A decision necessarily arrives while the turn is parked on the gate, so
  // this must precede both parseCommand and the isProcessing rejection.
  // Right after a request resolved, a keyword is acknowledged as a late
  // reply so it never leaks into the model as a chat prompt.
  const permissionReply = await bridge.permissions.handleResponse(
    chatId,
    text,
    bridge.controlChannel!,
  );
  if (permissionReply === "late") {
    await sendFeishuMessage(chatId, LATE_PERMISSION_ACK);
    return;
  }
  if (permissionReply) {
    if (!permissionReply.delivered) {
      await sendFeishuMessage(chatId, "⚠️ This request has expired.");
      return;
    }
    await sendFeishuMessage(chatId, ackFor(permissionReply.decision));
    return;
  }

  // ── Slash command detection ──
  const parsed = parseCommand(text);
  if (parsed) {
    if (isRegisteredCommand(parsed.name)) {
      logger.info(`Command: ${parsed.name} args="${parsed.args.slice(0, 40)}"`);
      try {
        const result = await dispatchCommand(parsed, {
          ipcClient: bridge.ipcClient!,
          control: bridge.controlChannel!,
          args: parsed.args,
          sender,
          chatId,
          isPrivateChat: event.chat_type === "p2p",
          sendReply: (r: string) => sendReply(chatId, r),
        });
        if (result) {
          await sendReply(chatId, result);
          logger.info(`📤 Command reply sent to ${chatLabel}`);
        }
      } catch (err: any) {
        logger.error(`Command dispatch error: ${err.message}`);
        await sendFeishuMessage(chatId, `❌ Command failed: ${err.message}`);
      }
      return;
    } else {
      // Unknown command — show help
      logger.warn(`Unknown command: ${parsed.name}`);
      await sendReply(
        chatId,
        `❓ Unknown command ${parsed.name}\n${formatHelp()}`,
      );
      return;
    }
  }

  // ── Regular message → AI daemon ──
  if (bridge.isProcessing) {
    logger.warn(`Rejected message from ${sender}: daemon busy`);
    await sendFeishuMessage(
      chatId,
      "⏳ Still processing the previous message, please wait…",
    );
    return;
  }

  try {
    const reply = await bridge.submitMessage(chatId, text);
    if (reply) {
      await sendReply(chatId, reply);
      logger.info(`📤 AI reply sent to ${chatLabel} (${reply.length} chars)`);
    }
  } catch (err: any) {
    logger.error(`Daemon error: ${err.message}`);
    await sendFeishuMessage(chatId, `❌ ${err.message}`);
  }
}

// ── Main ───────────────────────────────────────────────────────────────────

async function main() {
  const allowedChatIds = loadAllowedChatIds();
  const senderPolicy = loadFeishuSenderPolicy();
  requireSenderPolicy(senderPolicy);
  if (allowedChatIds.length === 0) {
    throw new Error(
      "Cannot start because no chat allowlist is configured. To fix, set feishu.allowedChatIds in config.json.",
    );
  }
  // ── Setup logging ──
  if (FLAGS.debug) setLogLevel("DEBUG");
  try {
    if (LOG_FILE) {
      fs.mkdirSync(path.dirname(LOG_FILE), { recursive: true });
      setLogFile(LOG_FILE);
    }
  } catch {}

  logger.info("═══════════════════════════════════════");
  logger.info("Kervan Feishu Gateway starting...");
  logger.info(`PID: ${process.pid}`);
  logger.info(`Log level: ${FLAGS.debug ? "DEBUG" : "INFO"}`);

  // ── PID file ──
  writePidFile();

  // ── Connect to daemon ──
  await bridge.connect();
  logger.info(`Daemon ready (session: ${bridge.daemonInfo?.session_id})`);
  setDaemonMetrics({
    reconnectCount: bridge.getReconnectCount(),
    lastConnectAt: bridge.getLastConnectAt(),
  });
  logger.info(
    `Registered ${Object.keys(COMMAND_REGISTRY).length} slash commands`,
  );

  // ── Start event consumer ──
  const consumer = startEventConsumer();
  const rl = readline.createInterface({
    input: consumer.stdout!,
    crlfDelay: Infinity,
  });

  consumer.stderr!.on("data", (d: Buffer) => {
    const msg = d.toString().trim();
    if (msg && !msg.includes("[bus]")) {
      logger.debug(`[lark-cli] ${msg}`);
    }
    // Extract meaningful status messages
    if (msg.includes("connected")) logger.info("Feishu WebSocket connected");
    if (msg.includes("disconnect"))
      logger.warn("Feishu WebSocket disconnected");
  });

  consumer.on("close", (code) => {
    logger.warn(`Event consumer exited (code=${code}), shutting down...`);
    cleanup();
  });

  // ── Card action consumer (interactive permission buttons) ──
  let cardConsumer: ChildProcess | null = null;
  cardActionSupport = await probeCardActionSupport();
  if (cardActionSupport) {
    cardConsumer = startCardActionConsumer();
    const cardRl = readline.createInterface({
      input: cardConsumer.stdout!,
      crlfDelay: Infinity,
    });
    cardRl.on("line", (line: string) => {
      const action = parseCardActionLine(
        line,
        allowedChatIds,
        senderPolicy.allowedUserIds,
        senderPolicy.allowAnySender,
      );
      if (!action) return;
      logger.info(`Card action: ${action.decision} in chat ${action.chatId}`);
      handleCardAction(action.chatId, action.decision).catch((err) => {
        logger.error(`Card action error: ${err.message}`);
      });
    });
    cardConsumer.stderr!.on("data", (d: Buffer) => {
      const msg = d.toString().trim();
      if (msg && !msg.includes("[bus]")) {
        logger.debug(`[lark-cli card] ${msg}`);
      }
    });
    cardConsumer.on("close", (code) => {
      // Clicks would silently die with the consumer; degrade to text-only
      // so future prompts stop carrying buttons we can no longer receive.
      logger.warn(
        `Card action consumer exited (code=${code}); falling back to text-only prompts`,
      );
      cardActionSupport = false;
    });
    logger.info("Interactive card permission prompts enabled");
  } else {
    logger.warn(
      "lark-cli does not support card.action.trigger — using text-reply permission prompts",
    );
  }

  // ── Process events ──
  rl.on("line", (line: string) => {
    const event = parseIncomingEventLine(
      line,
      BOT_OPEN_ID,
      allowedChatIds,
      senderPolicy.allowedUserIds,
      senderPolicy.allowAnySender,
    );
    if (!event) return;

    handleMessage(event).catch((err) => {
      logger.error(`Unhandled error in handleMessage: ${err.message}`);
    });
  });

  // ── Graceful shutdown ──
  let cleaningUp = false;
  function cleanup(exitCode = 0) {
    if (cleaningUp) return;
    cleaningUp = true;
    logger.info("Shutting down...");
    bridge.dispose();
    bridge.permissions.cleanup();
    cardConsumer?.kill("SIGTERM");
    consumer.kill("SIGTERM");
    removePidFile();
    process.exit(exitCode);
  }

  process.on("SIGINT", () => cleanup(0));
  process.on("SIGTERM", () => cleanup(0));
  installFeishuErrorHandlers();

  // Daemon loss: retry in place with bounded exponential backoff. Each new
  // client gets its own disconnect handler, so a later drop starts a fresh
  // budget; only a spent budget tears down children + PID file and exits.
  let reconnecting = false;
  function onDaemonLost(): void {
    if (cleaningUp || reconnecting) return;
    reconnecting = true;
    bridge.resetForDaemonLoss();
    void reconnectToDaemon({
      log: logger,
      connect: async () => {
        await bridge.connect();
        bridge.onDisconnect(onDaemonLost);
        setDaemonMetrics({
          reconnectCount: bridge.getReconnectCount(),
          lastConnectAt: bridge.getLastConnectAt(),
        });
      },
      sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
      cleanup: () => cleanup(1),
    }).finally(() => {
      reconnecting = false;
    });
  }
  bridge.onDisconnect(onDaemonLost);

  if (bridge.ipcClient?.connected) {
    logger.info("✅ Gateway ready — waiting for Feishu messages...");
  } else {
    // onDisconnect's immediate kick already started recovery above.
    logger.warn("⚠️ Daemon link dropped during startup — reconnecting...");
  }
}

const isMainEntry = (() => {
  try {
    return (
      Boolean(process.argv[1]) &&
      import.meta.url === pathToFileURL(fs.realpathSync(process.argv[1])).href
    );
  } catch {
    return false;
  }
})();

if (isMainEntry) {
  requireStateRoot((line) => logger.error(line));
  main().catch((err) => {
    // Structured workspace-trust deny: fail closed with the operator-facing
    // remediation — no inline approval on a messaging surface.
    const trustDeny = isWorkspaceUntrustedError(err);
    if (trustDeny) {
      logger.error(workspaceUntrustedMessage(trustDeny));
    } else {
      logger.error(`Fatal: ${err.message}`);
    }
    process.exit(1);
  });
}

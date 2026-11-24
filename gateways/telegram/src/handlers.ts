/**
 * Command handlers for the Telegram gateway.
 *
 * Shared commands delegate RPC + formatting to the canonical
 * GatewayCommandBridge with the Telegram HTML formatter. Only transport-bound
 * behavior stays local: the chat-bound /start and /status, document export via
 * sendDocument, the process-level /quit, and /help (which needs the Telegram
 * registry for its usage hints).
 */
import * as fs from "fs";
import * as path from "path";
import {
  CANONICAL_COMMAND_REGISTRY,
  GatewayCommandBridge,
  telegramHtmlFormatter,
  type GatewayAuthContext,
  type GatewaySessionState,
} from "kervan-ipc/gateway";
import type {
  ControlChannel,
  DaemonConnector,
  DaemonInfo,
  IpcClient,
} from "kervan-ipc";
import { createLogger } from "kervan-ipc/logger";
import {
  COMMAND_REGISTRY,
  formatStart,
  formatStatus,
  type SessionState,
} from "./commands.js";
import {
  formatTranscriptToMarkdown,
  defaultExportFilename,
  markdownToPdf,
  withPrivateExportDir,
} from "./export.js";

const logger = createLogger("telegram");

export interface CommandHandlerDeps {
  ipcClient: IpcClient;
  /** Dedicated connection for mid-turn RPCs (abort) — see attachControlChannel. */
  control: ControlChannel;
  daemonInfo: DaemonInfo;
  botUsername: string;
  sessionState: SessionState;
  daemonConnector: DaemonConnector;
  sendDocument: (
    chatId: number,
    document: string,
    options?: Record<string, unknown>,
  ) => Promise<unknown>;
  /** Stops the bot, closes connections, removes the PID file, and exits. */
  quitGateway: () => void;
}

export type CommandHandlerTable = Record<
  string,
  (
    args: string,
    chatId: number,
    auth?: GatewayAuthContext,
  ) => Promise<string> | string
>;

export function createCommandHandlers(
  deps: CommandHandlerDeps,
): CommandHandlerTable {
  const {
    ipcClient,
    control,
    daemonInfo,
    botUsername,
    sessionState,
    daemonConnector,
    sendDocument,
    quitGateway,
  } = deps;

  // One process serves one daemon session; keep /projects /home /back
  // navigation state alive across the per-dispatch bridge instances.
  const sharedState: GatewaySessionState = {
    lastProjectSession: null,
    lastProjectId: null,
    currentSessionId: sessionState.sessionId || "home",
  };

  function newBridge(): GatewayCommandBridge {
    return new GatewayCommandBridge(
      ipcClient,
      telegramHtmlFormatter,
      sharedState.currentSessionId,
      sharedState,
    );
  }

  function shared(cmd: string) {
    return async (
      args: string,
      _chatId: number,
      auth?: GatewayAuthContext,
    ): Promise<string> => {
      const result = await newBridge().dispatch(cmd, args, control, auth);
      return result ?? `Unknown command: ${cmd}`;
    };
  }

  function handleHelp(): string {
    return newBridge().formatHelp(COMMAND_REGISTRY);
  }

  function handleStatus(): string {
    return formatStatus(daemonInfo, botUsername, sessionState, {
      reconnectCount: daemonConnector.reconnectCount,
      lastConnectAt: daemonConnector.lastConnectAt,
    });
  }

  function handleStart(_args: string, chatId: number): string {
    return formatStart(daemonInfo, chatId, sessionState);
  }

  async function handleQuit(): Promise<string> {
    setTimeout(() => {
      logger.info("Quit requested via Telegram");
      quitGateway();
    }, 500);
    return "👋 Telegram Gateway is disconnecting... (daemon keeps running)";
  }

  async function handleExport(args: string, chatId: number): Promise<string> {
    if (!ipcClient.connected) return "⚠️ Daemon connection lost.";
    try {
      const result = await ipcClient.request<{
        messages: any[];
        count: number;
        total: number;
      }>("talkTail", { count: 9999 });
      if (result.count === 0) return "No conversation history in this session";

      const entries = result.messages.map((m: any) => ({
        role: m.role as "user" | "assistant",
        text: m.text || "",
        timestamp: m.timestamp,
        tools: m.tools,
      }));
      const markdown = formatTranscriptToMarkdown(entries, {
        sessionId: sessionState.sessionId,
      });

      const isPdf = args.trim().toLowerCase() === "pdf";
      const format = isPdf ? "pdf" : "markdown";
      const filename = defaultExportFilename(format);

      // The transcript can contain source code and pasted secrets — never
      // write it under a predictable world-readable name in os.tmpdir().
      await withPrivateExportDir(async (dir) => {
        const filepath = path.join(dir, filename);
        if (isPdf) {
          const pdfBuf = await markdownToPdf(markdown);
          fs.writeFileSync(filepath, pdfBuf, { mode: 0o600 });
        } else {
          fs.writeFileSync(filepath, markdown, {
            encoding: "utf-8",
            mode: 0o600,
          });
        }
        await sendDocument(chatId, filepath, {
          caption: isPdf
            ? "📄 Conversation Export (PDF)"
            : "📄 Conversation Export",
        });
      });
      return "";
    } catch (err) {
      return `❌ Command failed: ${err instanceof Error ? err.message : String(err)}`;
    }
  }

  const localHandlers: CommandHandlerTable = {
    "/help": handleHelp,
    "/status": handleStatus,
    "/start": handleStart,
    "/quit": handleQuit,
    "/export": handleExport,
  };

  const commandHandlers: CommandHandlerTable = {};
  for (const cmd of Object.keys(CANONICAL_COMMAND_REGISTRY)) {
    commandHandlers[cmd] =
      cmd in localHandlers ? localHandlers[cmd] : shared(cmd);
  }
  // Surface-only commands (if any) default to the bridge; override locally
  // when a transport concern requires it.
  for (const cmd of Object.keys(COMMAND_REGISTRY)) {
    if (!(cmd in commandHandlers)) {
      commandHandlers[cmd] =
        cmd in localHandlers ? localHandlers[cmd] : shared(cmd);
    }
  }
  return commandHandlers;
}

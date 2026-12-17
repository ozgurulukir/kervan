/**
 * Command system for Kervan WhatsApp Gateway.
 * Delegates core RPC command handlers to the shared Gateway SDK (`GatewayCommandBridge`)
 * while providing WhatsApp-specific CommandContext and gateway telemetry (/gateway, /status).
 */
import * as fs from "node:fs";
import * as os from "node:os";
import {
  CANONICAL_COMMAND_REGISTRY,
  GatewayCommandBridge,
  whatsappFormatter,
  parseCommand as sharedParseCommand,
  isRegisteredCommand as sharedIsRegisteredCommand,
  type GatewaySessionState,
} from "kervan-ipc/gateway";
import { type IpcClient, type ControlChannel } from "kervan-ipc";

const LOG_TAIL_CHARS = 3000;
const LOG_TAIL_READ_BYTES = 64 * 1024;

// ── WhatsApp CommandContext & Types ────────────────────────────────────────

export interface Command {
  name: string;
  description: string;
  usage?: string;
  handler: (ctx: CommandContext) => Promise<string | void>;
}

export interface CommandContext {
  ipcClient: IpcClient;
  /** Dedicated connection for mid-turn RPCs (abort) — see attachControlChannel. */
  control: ControlChannel;
  args: string;
  sender: string;
  jid: string;
  isPrivateChat?: boolean;
  sock: any;
}

export interface ParsedCommand {
  name: string;
  args: string;
}

export interface GatewayInfo {
  pid: number;
  startTime: number;
  logFile: string;
  name: string;
}

// ── Gateway & Daemon Runtime State ─────────────────────────────────────────

let _daemonInfo: { pid: number; session_id: string; cwd: string } | null = null;
let _daemonMetrics = { reconnectCount: 0, lastConnectAt: null as Date | null };
let _gatewayInfo: GatewayInfo | null = null;

export function setDaemonInfo(info: typeof _daemonInfo): void {
  _daemonInfo = info;
}

export function setDaemonMetrics(metrics: typeof _daemonMetrics): void {
  _daemonMetrics = metrics;
}

export function setGatewayInfo(info: GatewayInfo): void {
  _gatewayInfo = info;
}

// ── Parsing & Registration ────────────────────────────────────────────────

export function parseCommand(
  text: string,
): { name: string; args: string } | null {
  const parsed = sharedParseCommand(text);
  if (!parsed) return null;
  return { name: parsed.command, args: parsed.args };
}

export function isRegisteredCommand(name: string): boolean {
  return sharedIsRegisteredCommand(name, COMMAND_REGISTRY);
}

// ── Local Handlers (/gateway, /status) ────────────────────────────────────

async function handleGateway(ctx: CommandContext): Promise<string> {
  const args = ctx.args.trim();
  const parts = args.split(/\s+/);
  const sub = parts[0] || "status";

  switch (sub) {
    case "status": {
      if (!_gatewayInfo) return "⚠️ Gateway info not initialized";
      const uptime = Math.floor((Date.now() - _gatewayInfo.startTime) / 1000);
      const mem = process.memoryUsage();
      let out = `⛵ *${_gatewayInfo.name} Gateway*\n\n`;
      out += `PID: ${_gatewayInfo.pid}\n`;
      out += `Uptime: ${Math.floor(uptime / 3600)}h ${Math.floor((uptime % 3600) / 60)}m ${uptime % 60}s\n`;
      out += `Memory RSS: ${(mem.rss / 1024 / 1024).toFixed(1)} MB\n`;
      out += `Memory Heap: ${(mem.heapUsed / 1024 / 1024).toFixed(1)} / ${(mem.heapTotal / 1024 / 1024).toFixed(1)} MB\n`;
      out += `Node.js: ${process.version}\n`;
      out += `Platform: ${os.platform()} ${os.arch()}\n`;
      out += `System uptime: ${Math.floor(os.uptime() / 3600)}h\n`;
      out += `Log: ${_gatewayInfo.logFile}\n`;
      out += `Daemon: ${_daemonInfo ? `🟢 pid=${_daemonInfo.pid}` : "🔴 Not connected"}\n`;
      return out;
    }
    case "ping":
      return "🏓 pong! Gateway is alive.";
    case "logs": {
      if (!_gatewayInfo) return "⚠️ Gateway info not initialized";
      const parsedN = Number.parseInt(parts[1], 10);
      const n = Number.isNaN(parsedN) ? 10 : Math.max(1, Math.min(parsedN, 50));
      let fh: fs.promises.FileHandle | null = null;
      try {
        fh = await fs.promises.open(_gatewayInfo.logFile, "r");
        const stat = await fh.stat();
        if (stat.size === 0) return "📄 Log is empty";
        // Read a few bytes before the exact cap: a tail can start inside a
        // multibyte character (WhatsApp logs contain emoji). Drop through the
        // first newline so only whole lines are reported.
        const readLen = Math.min(stat.size, LOG_TAIL_READ_BYTES + 3);
        const start = stat.size - readLen;
        const buf = Buffer.alloc(readLen);
        const { bytesRead } = await fh.read(buf, 0, readLen, start);
        let content = buf.subarray(0, bytesRead).toString("utf-8").trim();
        if (start > 0) {
          const firstBreak = content.indexOf("\n");
          content =
            firstBreak >= 0
              ? content.slice(firstBreak + 1)
              : content.replace(/^\uFFFD/, "");
        }
        if (!content) return "📄 Log is empty";
        const recent = content.split("\n").slice(-n);
        if (recent.length === 0) return "📄 Log is empty";
        return `📄 *Last ${recent.length} log lines*\n\n\`\`\`\n${recent.join("\n").slice(-LOG_TAIL_CHARS)}\n\`\`\``;
      } catch (e: any) {
        if (e?.code === "ENOENT") return "⚠️ Log file not found";
        return `⚠️ Unable to read log: ${e.message}`;
      } finally {
        await fh?.close().catch(() => {});
      }
    }
    default:
      return `📋 *Gateway Commands*\n\n• /gateway status — gateway runtime status\n• /gateway ping — connectivity test\n• /gateway logs [n] — last n log lines`;
  }
}

async function handleStatus(ctx: CommandContext): Promise<string> {
  const connected = ctx.ipcClient.connected
    ? "🟢 Connected"
    : "🔴 Disconnected";
  let out = `⛵ *Kervan WhatsApp Gateway*\n\nDaemon: ${connected}\n`;
  if (_daemonInfo) {
    out += `Daemon PID: ${_daemonInfo.pid}\nSession: ${_daemonInfo.session_id}\nCWD: ${_daemonInfo.cwd}\n`;
  }
  out += `Reconnects: ${_daemonMetrics.reconnectCount}\n`;
  out += `Last connect: ${_daemonMetrics.lastConnectAt?.toISOString() ?? "never"}\n`;
  return out;
}

export function formatHelp(): string {
  const groups: [string, string[]][] = [
    [
      "💬 *Conversation*",
      [
        "/compact",
        "/think",
        "/model",
        "/history",
        "/search",
        "/export",
        "/abort",
      ],
    ],
    ["📂 *Project & Git*", ["/projects", "/git", "/diff", "/commit"]],
    [
      "🔧 *Tools & Extensions*",
      ["/tools", "/health", "/mcp", "/skills", "/plugins"],
    ],
    ["⚙️ *Automation*", ["/team", "/task", "/tasks", "/task_stop", "/cron"]],
    ["📋 *Spec*", ["/spec"]],
    ["🚪 *Gateway*", ["/gateway"]],
    ["🔌 *Session*", ["/help", "/status", "/start", "/clear"]],
  ];

  let out = "📖 *Kervan Commands*\n\n";
  for (const [group, cmds] of groups) {
    out += `${group}\n`;
    for (const cmd of cmds) {
      const def = COMMAND_REGISTRY[cmd];
      if (def) {
        const usage = def.usage ? ` \`${def.usage}\`` : "";
        out += `  ${cmd} — ${def.description}${usage}\n`;
      }
    }
    out += "\n";
  }
  out += "_Send any non-command message to chat with the AI_";
  return out;
}

// ── Command Registry ───────────────────────────────────────────────────────

// Single-bot gateway: one process serves one daemon session, so the
// bridge's project navigation state lives at module scope and outlives
// the per-dispatch bridge instances (which capture the current IPC
// client and thus stay reconnect-safe).
const sharedSessionState: GatewaySessionState = {
  lastProjectSession: null,
  lastProjectId: null,
  currentSessionId: "home",
};

function makeSharedHandler(cmdName: string) {
  return async (ctx: CommandContext): Promise<string> => {
    const bridge = new GatewayCommandBridge(
      ctx.ipcClient,
      whatsappFormatter,
      "home",
      sharedSessionState,
    );
    const res = await bridge.dispatch(cmdName, ctx.args, ctx.control, {
      isPrivateChat: ctx.isPrivateChat ?? true,
      transport: "whatsapp",
      senderId: ctx.sender,
    });
    return res ?? `Unknown command: ${cmdName}`;
  };
}

const SURFACE_ONLY_COMMANDS: Record<string, Command> = {
  "/gateway": {
    name: "/gateway",
    description: "Gateway operations",
    usage: "/gateway status|ping|logs",
    handler: handleGateway,
  },
};

const LOCAL_OVERRIDES: Record<string, Command["handler"]> = {
  "/help": async () => formatHelp(),
  "/status": handleStatus,
  "/start": async () =>
    "⛵ *Kervan WhatsApp Gateway*\n\nWelcome to Kervan!\n\nSend a message to chat with the AI, or use slash commands.\nType /help to see all available commands.",
};

export const SURFACE_ONLY_COMMAND_KEYS: ReadonlySet<string> = new Set(
  Object.keys(SURFACE_ONLY_COMMANDS),
);

export const COMMAND_REGISTRY: Record<string, Command> = {
  ...Object.fromEntries(
    Object.entries(CANONICAL_COMMAND_REGISTRY).map(([name, def]) => [
      name,
      {
        name,
        description: def.description,
        usage: def.usage,
        handler: LOCAL_OVERRIDES[name] ?? makeSharedHandler(name),
      },
    ]),
  ),
  ...SURFACE_ONLY_COMMANDS,
};

// ── Dispatch ───────────────────────────────────────────────────────────────

export async function dispatchCommand(
  ctx: CommandContext,
): Promise<string | null> {
  const parsed = parseCommand(ctx.args);
  if (!parsed) return null;

  const command = COMMAND_REGISTRY[parsed.name];
  if (!command) return null;

  const commandCtx: CommandContext = {
    ...ctx,
    args: parsed.args,
  };

  try {
    const result = await command.handler(commandCtx);
    return typeof result === "string" ? result : null;
  } catch (err: any) {
    const message = err instanceof Error ? err.message : String(err);
    return `❌ Command failed\n${message}`;
  }
}

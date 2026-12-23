/**
 * Command metadata and parsing for the Kervan Telegram gateway.
 *
 * The registry is derived from the canonical Gateway SDK registry so every
 * surface exposes the same command set. Only usage hints that describe
 * Telegram-specific behavior are overridden locally; descriptions stay
 * canonical. RPC + formatting live in GatewayCommandBridge (see handlers.ts).
 */
import {
  CANONICAL_COMMAND_REGISTRY,
  isRegisteredCommand as sharedIsRegisteredCommand,
  parseCommand as sharedParseCommand,
} from "kervan-ipc/gateway";

export interface InitializeResult {
  capabilities: { tools: boolean; streaming: boolean; permissions: boolean };
  session_id: string;
  reconnected: boolean;
  resumed: boolean;
  message_count: number;
  shared?: boolean;
  /** This connection's shared-session client id (absent on legacy daemons). */
  client_id?: number;
}

export interface SessionState {
  resumed: boolean;
  messageCount: number;
  sessionId: string;
  shared?: boolean;
}

export interface CommandDefinition {
  /** Canonical bot-menu text (truncated only when sent to setMyCommands). */
  description: string;
  /** Richer usage line shown by /help. */
  usage?: string;
}

/**
 * Telegram-only usage hints. These document transport-specific behavior
 * (e.g. PDF export via sendDocument) without changing canonical descriptions.
 */
const SURFACE_USAGE_OVERRIDES: Record<string, string> = {
  "/export": "Export conversation as Markdown or PDF (/export pdf)",
  "/mcp": "MCP servers: /mcp [refresh [server]]",
};

/**
 * Telegram-only commands not present in the canonical registry. Kept as an
 * explicit extension point so the parity test can allowlist them by name.
 */
const SURFACE_ONLY_COMMANDS: Record<string, CommandDefinition> = {};

export const COMMAND_REGISTRY: Record<string, CommandDefinition> = {
  ...Object.fromEntries(
    Object.entries(CANONICAL_COMMAND_REGISTRY).map(([name, def]) => [
      name,
      {
        description: def.description,
        usage: SURFACE_USAGE_OVERRIDES[name] ?? def.usage,
      },
    ]),
  ),
  ...SURFACE_ONLY_COMMANDS,
};

/** Commands whose usage text is intentionally overridden for this surface. */
export const SURFACE_USAGE_OVERRIDE_KEYS: ReadonlySet<string> = new Set(
  Object.keys(SURFACE_USAGE_OVERRIDES),
);

/** Commands that exist only on the Telegram surface. */
export const SURFACE_ONLY_COMMAND_KEYS: ReadonlySet<string> = new Set(
  Object.keys(SURFACE_ONLY_COMMANDS),
);

/**
 * Telegram group messages address commands as `/model@botname`. Strip the
 * `@[A-Za-z0-9_]+` suffix from the command token before delegating to the
 * shared parser; the shared parser strips it too (#1307 parity, pinned in
 * `kervan-web/tests/command_parity.rs` and here), so this is belt-and-braces
 * at the surface boundary.
 */
export function stripBotSuffix(text: string): string {
  return text.replace(/^(\/\S+)@[A-Za-z0-9_]+/, "$1");
}

export function parseCommand(
  text: string,
): { command: string; args: string } | null {
  return sharedParseCommand(stripBotSuffix(text));
}

export function isRegisteredCommand(text: string): boolean {
  return sharedIsRegisteredCommand(text, COMMAND_REGISTRY);
}

export interface TelegramMenuCommand {
  command: string;
  description: string;
}

/**
 * Telegram's setMyCommands caps descriptions at 32 characters. Keep the full
 * canonical text in the registry and truncate only at the API boundary.
 */
export function toTelegramMenuCommands(
  registry: Record<string, CommandDefinition> = COMMAND_REGISTRY,
): TelegramMenuCommand[] {
  return Object.entries(registry).map(([name, def]) => {
    const chars = [...def.description];
    const description =
      chars.length <= 32 ? def.description : chars.slice(0, 31).join("") + "…";
    return { command: name.slice(1), description };
  });
}

export function formatError(err: unknown): string {
  if (err instanceof Error) {
    return `❌ Command failed: ${err.message}`;
  }
  return `❌ Command failed: ${String(err)}`;
}

/** Telegram-flavored /status: bot identity and session resume are local. */
export function formatStatus(
  daemonInfo: { pid: number; session_id: string; cwd: string },
  botUsername: string,
  sessionState: SessionState,
  metrics?: { reconnectCount: number; lastConnectAt: Date | null },
): string {
  const sessionLine = sessionState.resumed
    ? `🔄 Resumed session (${sessionState.messageCount} messages)`
    : "🆕 New session";
  return (
    `⛵ Kervan Status\n\n` +
    `Daemon   pid=${daemonInfo.pid}\n` +
    `Session  ${daemonInfo.session_id}\n` +
    `CWD      ${daemonInfo.cwd}\n` +
    `Bot      @${botUsername}\n\n` +
    `Reconnects ${metrics?.reconnectCount ?? 0}\n` +
    `Last connect ${metrics?.lastConnectAt?.toISOString() ?? "never"}\n\n` +
    sessionLine
  );
}

/** Telegram-flavored /start: bound to the requesting chat id. */
export function formatStart(
  daemonInfo: { pid: number; session_id: string },
  chatId: number,
  sessionState: SessionState,
): string {
  let msg =
    `⛵ Kervan Telegram Gateway\n\n` +
    `Connected to daemon pid=${daemonInfo.pid}\n` +
    `Session: ${daemonInfo.session_id}\n` +
    `Your chat ID: ${chatId}\n\n` +
    `Send me any message to chat with Kervan.`;
  if (sessionState.resumed) {
    msg += `\n\n🔄 Resumed previous conversation (${sessionState.messageCount} messages)`;
  }
  return msg;
}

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
  extractBotMention,
  isRegisteredCommand as sharedIsRegisteredCommand,
  parseCommand as sharedParseCommand,
} from "kervan-ipc/gateway";

export { extractBotMention };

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
 * Telegram group messages address commands as `/model@botname`. The shared
 * parser strips a trailing `@[a-z0-9_]+` suffix anchored at the end of the
 * command token (#1307 parity with Rust `parse_command`, pinned in
 * `kervan-web/tests/command_parity.rs`); telegram delegates plainly — a
 * local pre-strip with weaker anchoring would diverge from that parity.
 */
export function parseCommand(
  text: string,
): { command: string; args: string } | null {
  return sharedParseCommand(text);
}

export function isRegisteredCommand(text: string): boolean {
  return sharedIsRegisteredCommand(text, COMMAND_REGISTRY);
}

/**
 * True when `text` is a slash command explicitly addressed to another bot
 * (`/model@other_bot` in a group chat). When this bot's own `botUsername` is
 * unknown and the command carries an `@` suffix, fail closed: we cannot prove
 * the mention is ours, so the command is treated as addressed elsewhere
 * (#1331) rather than risking another bot's command being executed here.
 * Unsuffixed commands (`/model`) are never considered "for another bot", so
 * they keep working even when the username could not be resolved.
 */
export function isCommandForOtherBot(
  text: string,
  botUsername: string | undefined,
): boolean {
  const mention = extractBotMention(text);
  if (mention === null) return false;
  if (!botUsername) return true;
  return mention !== botUsername.toLowerCase();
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
  botUsername: string | undefined,
  sessionState: SessionState,
  metrics?: { reconnectCount: number; lastConnectAt: Date | null },
): string {
  const sessionLine = sessionState.resumed
    ? `🔄 Resumed session (${sessionState.messageCount} messages)`
    : "🆕 New session";
  // getMe() may omit username; never render a fabricated @handle (#1373).
  const botLine = botUsername
    ? `Bot      @${botUsername}`
    : "Bot      (username unavailable)";
  return (
    `⛵ Kervan Status\n\n` +
    `Daemon   pid=${daemonInfo.pid}\n` +
    `Session  ${daemonInfo.session_id}\n` +
    `CWD      ${daemonInfo.cwd}\n` +
    `${botLine}\n\n` +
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

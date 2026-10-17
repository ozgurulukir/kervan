/**
 * Telegram gateway configuration — reads token, chat allowlist and egress
 * proxy from ~/.baoclaw/config.json with env-var fallback for the token.
 */
import {
  configPath,
  loadConfig as loadSharedConfig,
  type TelegramConfig,
} from "baoclaw-ipc/config";

export const CONFIG_PATH = configPath();
export type { TelegramConfig };

export function loadConfig(customPath?: string): TelegramConfig {
  const cfg = loadSharedConfig(customPath);
  return (
    cfg.telegram ?? {
      token: process.env.TELEGRAM_BOT_TOKEN || "",
      allowedChatIds: [],
      proxy: null,
      escalationChatId: null,
    }
  );
}

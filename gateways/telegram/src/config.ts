/**
 * Telegram gateway configuration — reads token, chat allowlist and egress
 * proxy from ~/.kervan/config.json with env-var fallback for the token.
 */
import {
  kervanHome,
  configPath,
  loadConfig as loadSharedConfig,
  type TelegramConfig,
} from "kervan-ipc/config";

export const CONFIG_PATH = configPath();
export { kervanHome };
export type { TelegramConfig };

export function loadConfig(customPath?: string): TelegramConfig {
  const cfg = loadSharedConfig(customPath);
  return (
    cfg.telegram ?? {
      token: process.env.TELEGRAM_BOT_TOKEN || "",
      allowedChatIds: [],
      allowedUserIds: [],
      proxy: null,
      escalationChatId: null,
    }
  );
}

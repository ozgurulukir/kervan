/** Command-result delivery: sanitize, split balanced HTML, send with fallback. */
import { sanitizeTelegramHtml } from "kervan-ipc/gateway";
import { telegramHtmlToPlain } from "./media.js";
import { splitHtmlMessage } from "./htmlMessageSplitter.js";
import { splitMessage } from "./messageSplitter.js";

export type TelegramCommandSender = (
  chatId: number,
  text: string,
  options?: Record<string, unknown>,
) => Promise<unknown>;

export async function sendCommandResult(
  chatId: number,
  result: string,
  sendMessage: TelegramCommandSender,
  max = 4096,
): Promise<void> {
  const html = sanitizeTelegramHtml(result);
  const chunks = splitHtmlMessage(html, max, {
    plain: telegramHtmlToPlain,
    split: splitMessage,
  });
  for (const chunk of chunks) {
    try {
      await sendMessage(chatId, chunk, { parse_mode: "HTML" });
    } catch {
      await sendMessage(chatId, telegramHtmlToPlain(chunk));
    }
  }
}

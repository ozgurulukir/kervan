/** Explicit outcome for non-text Telegram messages the gateway cannot handle. */
export interface NonTextMessage {
  voice?: unknown;
  video_note?: unknown;
  audio?: unknown;
  text?: string;
  caption?: string;
}

export type NoticeSender = (chatId: number, text: string) => Promise<unknown>;

const VOICE_NOTICE =
  "🎙️ Voice notes are not supported by this gateway yet — please send text or a document instead.";
const AUDIO_NOTICE =
  "🎵 Audio files are not supported by this gateway yet — please send text or a document instead.";

/**
 * Returns true when a user-facing notice was sent. Every other unhandled
 * message type gets an operator log line, never a silent bare return.
 */
export async function handleNonTextMessage(
  msg: NonTextMessage,
  chatId: number,
  sendMessage: NoticeSender,
  log: (line: string) => void = () => {},
): Promise<boolean> {
  if (msg.voice || msg.video_note) {
    try {
      await sendMessage(chatId, VOICE_NOTICE);
      log(
        `Voice note in chat ${chatId}: no STT surface configured; notice sent`,
      );
      return true;
    } catch (err) {
      log(`Voice note in chat ${chatId}: notice failed: ${String(err)}`);
      return false;
    }
  }
  if (msg.audio) {
    try {
      await sendMessage(chatId, AUDIO_NOTICE);
      log(`Audio message in chat ${chatId}: unsupported format; notice sent`);
      return true;
    } catch (err) {
      log(`Audio message in chat ${chatId}: notice failed: ${String(err)}`);
      return false;
    }
  }
  log(
    `Ignoring non-text Telegram message in chat ${chatId}: no handler and no user-visible payload`,
  );
  return false;
}

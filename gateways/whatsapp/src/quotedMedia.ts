/**
 * Quoted-media recovery for the WhatsApp gateway (#1201).
 *
 * Baileys carries a reply's quoted payload at
 * `message.extendedTextMessage.contextInfo.quotedMessage`. The gateway used to
 * inspect only top-level media, so a reply quoting an image or document reached
 * the daemon as bare text. This module classifies the quoted payload, builds a
 * message-shaped wrapper the existing MediaHandler can download, and never
 * drops a quote silently: unsupported and failed downloads get an explicit
 * notice. All I/O and queue admission arrive as injected seams so tests stay
 * hermetic (no daemon, no Baileys, no real temp roots).
 */

export type QuotedMediaKind = "none" | "image" | "document" | "unsupported";

export const QUOTED_MEDIA_UNSUPPORTED =
  "⚠️ Quoted video/audio/sticker media is not supported. Please send the media as a standalone message.";
export const QUOTED_MEDIA_FAILED =
  "⚠️ The quoted media could not be downloaded. Please resend it as a standalone message.";
export const QUOTED_MEDIA_QUEUE_FULL =
  "⚠️ Message queue is full — the quoted media was not attached. Please retry.";
export const QUOTED_MEDIA_DISABLED =
  "⚠️ Media is disabled — the quoted media was not attached.";

export interface QuotedMediaDocument {
  attachment: unknown;
  fileName: string;
}

export interface QuotedMediaEntry {
  prompt: string;
  attachments?: unknown[];
}

export interface QuotedMediaDeps {
  enabled: boolean;
  downloadImage: (wrapped: unknown) => Promise<string | null>;
  uploadDocument: (wrapped: unknown) => Promise<QuotedMediaDocument | null>;
  submit: (entry: QuotedMediaEntry) => boolean;
  notify: (text: string) => Promise<void>;
  cleanupImage?: (path: string) => void;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function contextInfoOf(
  message: Record<string, unknown>,
): Record<string, unknown> | null {
  for (const carrier of [
    message.extendedTextMessage,
    message.imageMessage,
    message.documentMessage,
    message.documentWithCaptionMessage,
  ]) {
    if (!isRecord(carrier) || !isRecord(carrier.contextInfo)) continue;
    return carrier.contextInfo;
  }
  return null;
}

/** The quoted payload of an inbound message, if one was attached. */
export function quotedMessage(msg: unknown): Record<string, unknown> | null {
  if (!isRecord(msg) || !isRecord(msg.message)) return null;
  const context = contextInfoOf(msg.message);
  if (!context || !isRecord(context.quotedMessage)) return null;
  return context.quotedMessage;
}

export function quotedMediaKind(
  quoted: Record<string, unknown>,
): QuotedMediaKind {
  if (quoted.imageMessage) return "image";
  if (quoted.documentMessage) return "document";
  const caption = quoted.documentWithCaptionMessage;
  if (
    isRecord(caption) &&
    isRecord(caption.message) &&
    caption.message.documentMessage
  ) {
    return "document";
  }
  if (
    quoted.videoMessage ||
    quoted.audioMessage ||
    quoted.stickerMessage ||
    quoted.paymentMessage
  ) {
    return "unsupported";
  }
  return "none";
}

/** Reuse the original key so Baileys can resolve the quoted media's key. */
export function wrapQuotedMessage(
  msg: unknown,
  quoted: Record<string, unknown>,
): { key: unknown; message: Record<string, unknown> } | null {
  if (!isRecord(msg)) return null;
  return { key: msg.key, message: quoted };
}

function promptFor(text: string, fallback: string, detail: string): string {
  const body = text.trim() || fallback;
  return `${body}\n${detail}`;
}

/** A notice-only outcome still submits the user's own text: an explicit media
 *  notice must never become a reason to drop the prompt (#1227 review). */
function submitTextWithNotice(
  text: string,
  notice: string,
  deps: QuotedMediaDeps,
): Promise<boolean> {
  // A no-caption quote has no text of its own: notify, never enqueue an
  // empty prompt that would reach the daemon as a blank turn.
  if (!text.trim()) {
    return deps.notify(notice).then(() => true);
  }
  const accepted = deps.submit({ prompt: text });
  return deps.notify(notice).then(async () => {
    if (!accepted) await deps.notify(QUOTED_MEDIA_QUEUE_FULL);
    return true;
  });
}

/**
 * Attach quoted image/file media to the queued daemon entry. The caller owns
 * command/permission precedence; when no media can be attached, the original
 * text is still submitted with a notice. Returns true only for a quoted
 * media message; a plain quote is left to the normal text path.
 */
export async function handleQuotedMedia(
  msg: unknown,
  text: string,
  deps: QuotedMediaDeps,
): Promise<boolean> {
  const quoted = quotedMessage(msg);
  if (!quoted) return false;
  const kind = quotedMediaKind(quoted);
  if (kind === "none") return false;
  if (!deps.enabled) {
    return submitTextWithNotice(text, QUOTED_MEDIA_DISABLED, deps);
  }
  if (kind === "unsupported") {
    return submitTextWithNotice(text, QUOTED_MEDIA_UNSUPPORTED, deps);
  }

  const wrapped = wrapQuotedMessage(msg, quoted);
  if (!wrapped) {
    return submitTextWithNotice(text, QUOTED_MEDIA_FAILED, deps);
  }

  if (kind === "image") {
    const path = await deps.downloadImage(wrapped);
    if (!path) {
      return submitTextWithNotice(text, QUOTED_MEDIA_FAILED, deps);
    }
    const accepted = deps.submit({
      prompt: promptFor(
        text,
        "Please describe this quoted image",
        `[Image path: ${path}]`,
      ),
    });
    if (!accepted) {
      deps.cleanupImage?.(path);
      await deps.notify(QUOTED_MEDIA_QUEUE_FULL);
    }
    return true;
  }

  const doc = await deps.uploadDocument(wrapped);
  if (!doc) {
    return submitTextWithNotice(text, QUOTED_MEDIA_FAILED, deps);
  }
  const accepted = deps.submit({
    prompt: promptFor(
      text,
      "Please review this quoted document",
      `[Quoted document: ${doc.fileName}]`,
    ),
    attachments: [doc.attachment],
  });
  if (!accepted) await deps.notify(QUOTED_MEDIA_QUEUE_FULL);
  return true;
}

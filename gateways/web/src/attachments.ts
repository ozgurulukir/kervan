/**
 * Whitelist sanitizer for browser-supplied attachments (#535).
 * Drops unknown keys, enforces allowed attachment types, validates MIME types,
 * and caps count and byte size.
 */

export const MAX_ATTACHMENTS = 10;
/** Base64 character length cap (~7.5 MB raw payload per attachment). */
export const MAX_ATTACHMENT_DATA_CHARS = 10 * 1024 * 1024;

const ALLOWED_ATTACHMENT_TYPES = new Set(["image", "document"]);
const MIME_TYPE_RE =
  /^[a-zA-Z0-9]+[a-zA-Z0-9!#$&^_.+-]*\/[a-zA-Z0-9!#$&^_.+-]+$/;

export interface SanitizedAttachment {
  type: "image" | "document";
  source: {
    type: "base64";
    media_type: string;
    data: string;
  };
}

export function sanitizeAttachments(
  raw: unknown,
): SanitizedAttachment[] | undefined {
  if (!Array.isArray(raw) || raw.length === 0) return undefined;

  const sanitized: SanitizedAttachment[] = [];
  for (const item of raw.slice(0, MAX_ATTACHMENTS)) {
    if (!item || typeof item !== "object" || Array.isArray(item)) continue;
    const type = (item as Record<string, unknown>).type;
    if (typeof type !== "string" || !ALLOWED_ATTACHMENT_TYPES.has(type)) {
      continue;
    }

    const source = (item as Record<string, unknown>).source;
    if (!source || typeof source !== "object" || Array.isArray(source)) {
      continue;
    }
    const src = source as Record<string, unknown>;
    if (src.type !== "base64") continue;

    const mediaType = src.media_type;
    if (
      typeof mediaType !== "string" ||
      mediaType.length > 100 ||
      !MIME_TYPE_RE.test(mediaType)
    ) {
      continue;
    }

    const data = src.data;
    if (
      typeof data !== "string" ||
      data.length === 0 ||
      data.length > MAX_ATTACHMENT_DATA_CHARS
    ) {
      continue;
    }

    // Whitelist rebuild: only permitted keys and shapes
    sanitized.push({
      type: type as "image" | "document",
      source: {
        type: "base64",
        media_type: mediaType,
        data,
      },
    });
  }

  return sanitized.length > 0 ? sanitized : undefined;
}

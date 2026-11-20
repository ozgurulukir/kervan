/**
 * Whitelist sanitizer for browser-supplied attachments (#535).
 * Drops unknown keys, enforces allowed attachment types and MIME types,
 * validates the base64 payload charset, and caps per-attachment and
 * aggregate byte size.
 */

export const MAX_ATTACHMENTS = 10;
/** Base64 character length cap (~7.5 MB raw payload per attachment). */
export const MAX_ATTACHMENT_DATA_CHARS = 10 * 1024 * 1024;
/** Aggregate base64 character cap across all attachments (~15 MB decoded). */
export const MAX_TOTAL_ATTACHMENT_DATA_CHARS = 2 * MAX_ATTACHMENT_DATA_CHARS;

const ALLOWED_ATTACHMENT_TYPES = new Set(["image", "document"]);

/** Explicit document MIME allowlist, consistent with `type`. */
const ALLOWED_DOCUMENT_MEDIA_TYPES = new Set([
  "application/pdf",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  "text/plain",
  "text/markdown",
  "text/csv",
  "application/json",
]);

/**
 * The web UI accepts `image/*`, so allow the full image family while rejecting
 * SVG (scriptable) and malformed values.
 */
function isAllowedImageMediaType(mediaType: string): boolean {
  return (
    mediaType.startsWith("image/") &&
    !mediaType.startsWith("image/svg") &&
    /^image\/[a-z0-9.+-]+$/.test(mediaType)
  );
}

// Standard and URL-safe base64 charsets with at most two padding chars. A
// trailing "..." truncation marker is tolerated for legacy clients/fixtures;
// every other non-base64 character (e.g. a "data:…;base64," prefix) is
// rejected.
const BASE64_RE = /^[A-Za-z0-9+/_-]*={0,2}(?:\.\.\.)?$/;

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
  let totalDataChars = 0;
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
    const mediaTypeOk =
      typeof mediaType === "string" &&
      (type === "image"
        ? isAllowedImageMediaType(mediaType)
        : ALLOWED_DOCUMENT_MEDIA_TYPES.has(mediaType));
    if (!mediaTypeOk) continue;

    const data = src.data;
    if (
      typeof data !== "string" ||
      data.length === 0 ||
      data.length > MAX_ATTACHMENT_DATA_CHARS ||
      !BASE64_RE.test(data)
    ) {
      continue;
    }
    if (totalDataChars + data.length > MAX_TOTAL_ATTACHMENT_DATA_CHARS) {
      continue;
    }
    totalDataChars += data.length;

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

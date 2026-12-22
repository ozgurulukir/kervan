/**
 * Split assistant markdown into plain markdown chunks and parsed `smartui`
 * fenced blocks so `MarkdownBody` can mount the SolidJS `<SmartUI />`
 * renderer inline without running it on streaming tails or touching the
 * DOMPurify pipeline for ordinary markdown.
 */
export type MarkdownSegment =
  | { kind: "markdown"; text: string }
  | { kind: "smartui"; spec: Record<string, unknown> | unknown[]; raw: string };

const SMARTUI_FENCE_HINT = /```smartui/i;
const SMARTUI_FENCE =
  /(^|\r?\n)```smartui(?:[ \t]+[^\n]*)?[ \t]*\r?\n([\s\S]*?)\r?\n[ \t]*```(?=[ \t]*\r?\n|$)/gi;

function parseSpec(body: string): Record<string, unknown> | unknown[] | null {
  try {
    const parsed: unknown = JSON.parse(body.trim());
    if (parsed !== null && typeof parsed === "object") {
      return parsed as Record<string, unknown> | unknown[];
    }
  } catch {
    // Malformed JSON falls back to rendering as a normal code fence.
  }
  return null;
}

/**
 * Splits `text` into ordered markdown and SmartUI segments.
 * Unclosed or invalid `smartui` fences stay as markdown so they degrade
 * cleanly as readable code blocks.
 */
export function splitSmartuiSegments(text: string): MarkdownSegment[] {
  if (!text || !SMARTUI_FENCE_HINT.test(text)) {
    return [{ kind: "markdown", text }];
  }

  const segments: MarkdownSegment[] = [];
  let cursor = 0;
  SMARTUI_FENCE.lastIndex = 0;

  let match: RegExpExecArray | null;
  while ((match = SMARTUI_FENCE.exec(text)) !== null) {
    const prefix = match[1] ?? "";
    const fenceStart = match.index + prefix.length;
    const fenceEnd = match.index + match[0].length;
    const body = match[2] ?? "";
    const spec = parseSpec(body);

    if (!spec) {
      continue;
    }

    if (fenceStart > cursor) {
      const before = text.slice(cursor, fenceStart);
      if (before.trim().length > 0) {
        segments.push({ kind: "markdown", text: before });
      }
    }

    segments.push({ kind: "smartui", spec, raw: body });
    cursor = fenceEnd;
  }

  if (segments.length === 0) {
    return [{ kind: "markdown", text }];
  }

  if (cursor < text.length) {
    const after = text.slice(cursor);
    if (after.trim().length > 0) {
      segments.push({ kind: "markdown", text: after });
    }
  }

  return segments;
}

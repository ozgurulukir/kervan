/**
 * Mermaid syntax escaping for the Graph & DAG panel (#1239,
 * successor of the helpers in `graphVisualizer.js` #768).
 *
 * Diagram source is model/agent-produced, so every id and label is
 * escaped before it reaches `mermaid.render`: ids collapse to
 * `[A-Za-z0-9_]` (non-ASCII ids hash to a stable `n_<base36>`),
 * labels neutralize quotes/brackets/newlines, and a raw `|` is
 * entity-escaped because it would close an edge label early.
 */

function hashId(id: string): string {
  let hash = 0;
  for (let i = 0; i < id.length; i++) {
    hash = ((hash << 5) - hash + id.charCodeAt(i)) | 0;
  }
  return "n_" + Math.abs(hash).toString(36);
}

export function escapeMermaidId(id: string | null | undefined): string {
  if (!id) return "node";
  if (/[^\x00-\x7F]/.test(id)) return hashId(id);
  let s = String(id).replace(/[^a-zA-Z0-9_]/g, "_");
  if (s.replace(/_/g, "").length === 0) {
    s = hashId(id);
  } else if (/^[0-9]/.test(s)) {
    s = "n_" + s;
  }
  return s;
}

export function escapeMermaidLabel(text: string | null | undefined): string {
  if (!text) return "";
  return (
    String(text)
      .replace(/"/g, "#quot;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      // A raw `|` closes an edge's `-->|label|` early and breaks the parse (#768).
      .replace(/\|/g, "#124;")
      .replace(/\r?\n/g, "<br/>")
      .trim()
  );
}

/** Last `:` segment of a URN, or the id itself. */
export function shortLabel(urnOrId: string | null | undefined): string {
  if (!urnOrId) return "";
  if (urnOrId.startsWith("urn:")) {
    const parts = urnOrId.split(":");
    return parts[parts.length - 1] || urnOrId;
  }
  return urnOrId;
}

export function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function isWordCharCode(code: number): boolean {
  return (
    (code >= 48 && code <= 57) ||
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) ||
    code === 95
  );
}

/**
 * Zero-regex equivalent of `/(^|[^A-Za-z0-9_])<escaped>-\d+$/.test(rawNodeId)`.
 * Keeps `findInspectorHit` free of per-node RegExp compilation.
 */
function hasNumericSuffixMatch(rawNodeId: string, escaped: string): boolean {
  let end = rawNodeId.length;
  while (end > 0) {
    const code = rawNodeId.charCodeAt(end - 1);
    if (code < 48 || code > 57) break;
    end--;
  }
  if (end === rawNodeId.length || end === 0) return false;
  if (rawNodeId.charCodeAt(end - 1) !== 45 /* '-' */) return false;
  const tokenStart = end - 1 - escaped.length;
  if (tokenStart < 0 || !rawNodeId.startsWith(escaped, tokenStart)) {
    return false;
  }
  return (
    tokenStart === 0 || !isWordCharCode(rawNodeId.charCodeAt(tokenStart - 1))
  );
}

/**
 * Mermaid SVG node ids look like `<renderId>-<escapedId>-<index>`.
 * Match the escaped id as a whole token: `.includes("agent_1")` also
 * matches "agent_10" and opens the wrong node in the inspector (#768).
 */
export function nodeIdMatches(rawNodeId: string, id: string): boolean {
  const escaped = escapeMermaidId(id);
  if (!escaped) return false;
  return (
    rawNodeId === escaped ||
    rawNodeId.endsWith("-" + escaped) ||
    hasNumericSuffixMatch(rawNodeId, escaped)
  );
}

export function exactTextMatch(
  nodeText: string | null | undefined,
  ...values: Array<string | null | undefined>
): boolean {
  const text = String(nodeText ?? "").trim();
  return values.some((v) => v != null && text === String(v).trim());
}

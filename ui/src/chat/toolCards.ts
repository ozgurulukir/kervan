/** Tool-card formatting and result classification migrated from `toolCards.js` (#1237). */
import type { ToolRef } from "./types";

export function isShellToolName(name: unknown): boolean {
  return ["shell", "bash", "sh", "pwsh"].includes(
    String(name ?? "")
      .trim()
      .toLowerCase(),
  );
}

/** History tails carry `{name, detail}` objects; never stringify to `[object Object]`. */
export function toolLabel(tool: ToolRef | string | undefined): string {
  if (typeof tool === "string") return tool;
  return tool?.name || "?";
}

export function formatToolSummary(
  toolName: string,
  inp: Record<string, unknown> | undefined,
): string {
  const input = inp && typeof inp === "object" ? inp : {};
  const val = (key: string): string =>
    typeof input[key] === "string" ? (input[key] as string) : "";
  if (isShellToolName(toolName) && val("command")) return "$ " + val("command");
  if (["FileRead", "Read"].includes(toolName) && val("file_path"))
    return "\u{1F4C4} " + val("file_path");
  if (["FileWrite", "Write"].includes(toolName) && val("file_path"))
    return "\u270F\uFE0F " + val("file_path");
  if (["FileEdit", "Edit"].includes(toolName) && val("file_path"))
    return "\u270E " + val("file_path");
  if (toolName === "GrepTool" && val("pattern"))
    return "\u{1F50D} /" + val("pattern") + "/";
  if (toolName === "GlobTool" && val("pattern"))
    return "\u{1F4C2} " + val("pattern");
  if (toolName === "WebSearchTool" && val("query"))
    return '\u{1F50E} "' + val("query") + '"';
  if (toolName === "WebFetchTool" && val("url"))
    return "\u{1F310} " + val("url");
  if (toolName === "AgentTool" && val("prompt"))
    return "\u{1F916} " + val("prompt");
  return toolName;
}

export interface WebSearchResult {
  url: string;
  title: string;
  snippet: string;
}

/** Restrict result hrefs to http(s); `javascript:`/`data:`/`//` collapse to `#`. */
export function safeHref(url: unknown): string {
  const raw = String(url ?? "");
  return /^https?:\/\//i.test(raw) ? raw : "#";
}

export function webSearchResults(output: unknown): WebSearchResult[] {
  if (!output || typeof output !== "object") return [];
  const results = (output as { results?: unknown }).results;
  if (!Array.isArray(results)) return [];
  return results.slice(0, 8).map((item) => {
    const record =
      item && typeof item === "object" ? (item as Record<string, unknown>) : {};
    return {
      url: safeHref(record.url),
      title: String(record.title ?? ""),
      snippet: typeof record.snippet === "string" ? record.snippet : "",
    };
  });
}

function stringField(value: unknown): string {
  return typeof value === "string" && value ? value : "";
}

export function toolOutputText(name: string, output: unknown): string {
  if (typeof output === "string") return output;
  if (!output || typeof output !== "object") return "";
  const record = output as Record<string, unknown>;
  if (isShellToolName(name))
    return stringField(record.output) || stringField(record.stdout);
  return (
    stringField(record.output) ||
    stringField(record.stdout) ||
    stringField(record.content) ||
    stringField(record.result)
  );
}

export function formatToolOutputText(name: string, output: unknown): string {
  if (typeof output === "string") return output;
  if (!output || typeof output !== "object") return "";
  const record = output as Record<string, unknown>;
  if (isShellToolName(name))
    return stringField(record.output) || stringField(record.stdout);
  if (["FileRead", "Read"].includes(name))
    return (
      (record.lines_read || record.total_lines || "?") +
      " lines from " +
      (record.file_path || "")
    );
  if (["FileWrite", "Write"].includes(name))
    return (
      (record.file_path || "") +
      " (" +
      (record.bytes_written || "?") +
      " bytes)"
    );
  if (name === "GrepTool") {
    const matches = record.matches;
    return (Array.isArray(matches) ? matches.length : 0) + " matches";
  }
  if (name === "GlobTool") {
    const files = record.files;
    return (Array.isArray(files) ? files.length : 0) + " files";
  }
  if (name === "AgentTool") return stringField(record.result) || "done";
  return (
    stringField(record.output) ||
    stringField(record.stdout) ||
    stringField(record.content) ||
    stringField(record.result) ||
    JSON.stringify(output).slice(0, 500)
  );
}

export function toolOutputImages(output: unknown): string[] {
  if (!output || typeof output !== "object") return [];
  const record = output as Record<string, unknown>;
  const toDataUrl = (mime: unknown, data: unknown) =>
    typeof data === "string" && data
      ? "data:" + (stringField(mime) || "image/png") + ";base64," + data
      : "";
  if (
    record.type === "image" &&
    record.source &&
    typeof record.source === "object"
  ) {
    const src = record.source as Record<string, unknown>;
    const url = toDataUrl(src.media_type, src.data);
    if (url) return [url];
  }
  if (Array.isArray(record.content)) {
    const urls: string[] = [];
    for (const block of record.content) {
      if (!block || typeof block !== "object") continue;
      const b = block as Record<string, unknown>;
      if (b.type !== "image") continue;
      const src =
        b.source && typeof b.source === "object"
          ? (b.source as Record<string, unknown>)
          : null;
      const url = src
        ? toDataUrl(src.media_type, src.data)
        : toDataUrl(b.mimeType, b.data);
      if (url) urls.push(url);
    }
    if (urls.length) return urls;
  }
  if (record.type === "image") {
    const url = toDataUrl(record.mimeType, record.data);
    if (url) return [url];
  }
  return [];
}

export function toolImagePrompt(output: unknown): string {
  if (!output || typeof output !== "object") return "";
  return stringField((output as Record<string, unknown>).prompt);
}

export function psSummary(input: Record<string, unknown> | undefined): string {
  return Object.entries(input ?? {})
    .slice(0, 3)
    .map(([key, value]) => key + "=" + String(value).slice(0, 40))
    .join(", ");
}

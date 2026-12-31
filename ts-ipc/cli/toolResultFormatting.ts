import {
  DIM,
  FG_BLUE,
  FG_GRAY,
  FG_GREEN,
  FG_RED,
  FG_WHITE,
  RESET,
  UNDERLINE,
} from "../colors.js";
import { sanitizeTerminalText } from "../sanitize.js";
import { isShellToolName } from "./shellToolName.js";

/**
 * Strip terminal escapes from every string in a tool result once, at the
 * entry boundary. Every tool-specific branch below then interpolates only
 * sanitized data, so no field (WebSearch title/url/snippet, FileEdit error
 * or diff, Glob filename, ToolSearch name, …) can leak an OSC 52 / CSI
 * sequence. The color codes added by this module are applied afterwards and
 * therefore stay intact.
 */
function sanitizeOutput(value: unknown): unknown {
  if (typeof value === "string") return sanitizeTerminalText(value);
  if (Array.isArray(value)) return value.map(sanitizeOutput);
  if (value && typeof value === "object") {
    // Null-proto so a "__proto__" key cannot reach the prototype setter.
    const clean: Record<string, unknown> = Object.create(null);
    for (const [key, v] of Object.entries(value)) {
      // Keys are interpolated verbatim below (#1500): sanitize like values,
      // and strip newline/tab plus bidi/Cf controls (log forgery / reordering).
      const safeKey = sanitizeTerminalText(key).replace(
        /[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g,
        "",
      );
      clean[safeKey] = sanitizeOutput(v);
    }
    return clean;
  }
  return value;
}

export function formatToolResult(
  output: unknown,
  isError: boolean,
  toolName?: string,
  _toolInput?: unknown,
): string {
  output = sanitizeOutput(output);
  const prefix = isError ? `${FG_RED}✗${RESET}` : `${FG_GREEN}✓${RESET}`;

  if (typeof output === "string")
    return formatResultText(output, isError, prefix);
  if (typeof output !== "object" || output === null) {
    return `  ${prefix} ${isError ? FG_RED : FG_GRAY}${sanitizeTerminalText(output)}${RESET}`;
  }

  const o = output as Record<string, unknown>;

  if (isShellToolName(toolName)) {
    const text =
      typeof o.output === "string"
        ? o.output
        : typeof o.stdout === "string"
          ? o.stdout
          : "";
    const exitCode = typeof o.exit_code === "number" ? o.exit_code : null;
    if (!text.trim() && !isError)
      return `  ${prefix} ${DIM}(no output)${RESET}`;
    const exitSuffix =
      isError && exitCode !== null ? ` ${DIM}exit ${exitCode}${RESET}` : "";
    return formatResultText(text, isError, prefix) + exitSuffix;
  }

  if (toolName === "FileRead" || toolName === "Read") {
    const linesRead = o.lines_read ?? o.total_lines ?? "";
    return `  ${prefix} ${DIM}${linesRead} lines${o.file_path ? " from " + o.file_path : ""}${RESET}`;
  }

  if (toolName === "FileWrite" || toolName === "Write") {
    return `  ${prefix} ${DIM}${o.file_path ?? ""}${o.bytes_written ? " (" + o.bytes_written + " bytes)" : ""}${RESET}`;
  }

  if (toolName === "FileEdit" || toolName === "Edit") {
    if (isError && typeof o.error === "string")
      return `  ${prefix} ${FG_RED}${o.error}${RESET}`;
    const filePath = String(o.file_path ?? "");
    const oldStr = String(o.old_string ?? "");
    const newStr = String(o.new_string ?? "");
    if (!oldStr && !newStr) return `  ${prefix} ${DIM}${filePath}${RESET}`;

    const oldLines = oldStr.split("\n");
    const newLines = newStr.split("\n");
    const maxLines = Math.max(oldLines.length, newLines.length);
    const columns = process.stdout.columns;
    const halfWidth = Math.max(
      1,
      Math.min(
        55,
        Math.floor(
          (typeof columns === "number" && columns > 0 ? columns : 120) / 2,
        ) - 3,
      ),
    );
    const showLines = Math.min(maxLines, 20);

    const diffLines: string[] = [`  ${DIM}${filePath}${RESET}`];
    const leftHeader = `${FG_RED}─ removed (old)${RESET}`;
    const rightHeader = `${FG_GREEN}─ added (new)${RESET}`;
    diffLines.push(`  ${leftHeader.padEnd(halfWidth + 10)} │ ${rightHeader}`);
    diffLines.push(`  ${"─".repeat(halfWidth)}─┼─${"─".repeat(halfWidth)}`);

    for (let i = 0; i < showLines; i++) {
      const oLine = i < oldLines.length ? oldLines[i] : "";
      const nLine = i < newLines.length ? newLines[i] : "";
      const oPad =
        oLine.length > halfWidth ? oLine.slice(0, halfWidth - 1) + "…" : oLine;
      const nPad =
        nLine.length > halfWidth ? nLine.slice(0, halfWidth - 1) + "…" : nLine;
      const hasOld = i < oldLines.length;
      const hasNew = i < newLines.length;
      const isChanged = oLine !== nLine;
      const leftColor = !hasOld ? DIM : isChanged ? FG_RED : DIM;
      const rightColor = !hasNew ? DIM : isChanged ? FG_GREEN : DIM;
      const leftMarker = !hasOld ? " " : isChanged ? "-" : " ";
      const rightMarker = !hasNew ? " " : isChanged ? "+" : " ";

      const left = `${leftColor}${leftMarker} ${oPad.padEnd(halfWidth)}${RESET}`;
      const right = `${rightColor}${rightMarker} ${nPad.padEnd(halfWidth)}${RESET}`;
      diffLines.push(`  ${left} │ ${right}`);
    }

    if (maxLines > showLines) {
      diffLines.push(
        `  ${DIM}  … (${maxLines - showLines} more lines)${RESET}`,
      );
    }

    const removed = oldLines.filter(
      (l, i) => i >= newLines.length || l !== newLines[i],
    ).length;
    const added = newLines.filter(
      (l, i) => i >= oldLines.length || l !== oldLines[i],
    ).length;
    diffLines.push(
      `  ${FG_RED}-${removed}${RESET}  ${FG_GREEN}+${added}${RESET}`,
    );

    return diffLines.join("\n");
  }

  if (toolName === "GrepTool" || toolName === "Grep") {
    const matches = Array.isArray(o.matches) ? o.matches : [];
    const trunc = o.truncated ? " (truncated)" : "";
    if (matches.length === 0) return `  ${prefix} ${DIM}no matches${RESET}`;
    return `  ${prefix} ${DIM}${matches.length} match${matches.length > 1 ? "es" : ""}${trunc}${RESET}`;
  }

  if (toolName === "GlobTool" || toolName === "Glob") {
    const files = Array.isArray(o.files) ? o.files : [];
    if (files.length === 0) return `  ${prefix} ${DIM}no files found${RESET}`;
    const preview = files
      .slice(0, 4)
      .map((f: unknown) => String(f))
      .join(", ");
    const more = files.length > 4 ? ` +${files.length - 4} more` : "";
    return `  ${prefix} ${DIM}${files.length} files: ${preview}${more}${RESET}`;
  }

  if (toolName === "WebFetchTool" || toolName === "WebFetch") {
    const content = typeof o.content === "string" ? o.content : "";
    if (!content) return `  ${prefix} ${DIM}(empty response)${RESET}`;
    return `  ${prefix} ${DIM}${content.length.toLocaleString()} chars fetched${RESET}`;
  }

  if (
    toolName === "WebSearchTool" ||
    toolName === "Search" ||
    toolName === "WebSearch"
  ) {
    const results = Array.isArray(o.results)
      ? (o.results as Record<string, unknown>[])
      : [];
    if (results.length === 0) return `  ${prefix} ${DIM}no results${RESET}`;
    let out = `  ${prefix} ${DIM}${results.length} result${results.length !== 1 ? "s" : ""}${RESET}\n`;
    for (const r of results.slice(0, 5)) {
      const title = typeof r.title === "string" ? r.title : "";
      const url = typeof r.url === "string" ? r.url : "";
      const snippet = typeof r.snippet === "string" ? r.snippet : "";
      const shortTitle = title.length > 60 ? title.slice(0, 60) + "…" : title;
      const shortSnippet =
        snippet.length > 80 ? snippet.slice(0, 80) + "…" : snippet;
      out += `    ${FG_WHITE}${shortTitle}${RESET}\n`;
      out += `    ${FG_BLUE}${UNDERLINE}${url}${RESET}\n`;
      if (shortSnippet) out += `    ${DIM}${shortSnippet}${RESET}\n`;
    }
    if (results.length > 5)
      out += `    ${DIM}… +${results.length - 5} more${RESET}\n`;
    return out.trimEnd();
  }

  if (toolName === "AgentTool" || toolName === "Agent") {
    const text = typeof o.result === "string" ? o.result : "";
    const costVal = typeof o.cost_usd === "number" ? o.cost_usd : 0;
    const cost =
      costVal > 0 ? ` ${DIM}(` + "$" + `${costVal.toFixed(4)})${RESET}` : "";
    if (text) return formatResultText(text, isError, prefix) + cost;
    return `  ${prefix} ${DIM}done${RESET}${cost}`;
  }

  if (
    [
      "TodoWriteTool",
      "TodoWrite",
      "MemoryTool",
      "Memory",
      "ProjectNoteTool",
      "ProjectNote",
      "SaveProjectRule",
      "NotebookEditTool",
      "NotebookEdit",
    ].includes(toolName || "")
  ) {
    if (isError && typeof o.error === "string")
      return `  ${prefix} ${FG_RED}${o.error}${RESET}`;
    return `  ${prefix} ${DIM}done${RESET}`;
  }

  if (toolName === "ToolSearchTool" || toolName === "ToolSearch") {
    const matches = Array.isArray(o.matches) ? o.matches : [];
    if (matches.length === 0)
      return `  ${prefix} ${DIM}no matching tools${RESET}`;
    const names = matches
      .slice(0, 5)
      .map((m: unknown) =>
        typeof m === "object" && m !== null && "name" in m
          ? String((m as { name: unknown }).name)
          : String(m),
      )
      .join(", ");
    const more = matches.length > 5 ? ` +${matches.length - 5}` : "";
    return `  ${prefix} ${DIM}${names}${more}${RESET}`;
  }

  if (toolName === "Evolve" || toolName === "EvolveTool") {
    if (o.created) return `  ${prefix} ${DIM}skill created${RESET}`;
    if (o.improved) return `  ${prefix} ${DIM}skill improved${RESET}`;
    if (o.promoted) return `  ${prefix} ${DIM}skill promoted${RESET}`;
    if (typeof o.exported === "number")
      return `  ${prefix} ${DIM}${o.exported} skills exported${RESET}`;
    if (Array.isArray(o.candidates))
      return `  ${prefix} ${DIM}${o.candidates.length} candidates${RESET}`;
    return `  ${prefix} ${DIM}done${RESET}`;
  }

  if (Array.isArray(o.content)) {
    const blocks = o.content as Array<Record<string, unknown>>;
    const textParts = blocks
      .filter((c) => c?.type === "text" && typeof c?.text === "string")
      .map((c) => c.text as string);
    if (textParts.length > 0)
      return formatResultText(textParts.join("\n"), isError, prefix);
    const imgCount = blocks.filter((c) => c?.type === "image").length;
    if (imgCount > 0)
      return `  ${prefix} ${DIM}${imgCount} image${imgCount > 1 ? "s" : ""}${RESET}`;
  }

  const textField =
    o.output ?? o.stdout ?? o.content ?? o.result ?? o.text ?? o.message;
  if (typeof textField === "string" && textField.trim())
    return formatResultText(textField, isError, prefix);
  for (const key of Object.keys(o)) {
    if (Array.isArray(o[key]))
      return `  ${prefix} ${DIM}${(o[key] as unknown[]).length} ${key}${RESET}`;
  }
  const compact = JSON.stringify(output);
  if (compact.length <= 100) return `  ${prefix} ${FG_GRAY}${compact}${RESET}`;
  return `  ${prefix} ${FG_GRAY}${compact.slice(0, 100)}…${RESET}`;
}

export function formatResultText(
  text: string,
  isError: boolean,
  prefix: string,
): string {
  text = sanitizeTerminalText(text).replace(
    /[A-Za-z0-9+/=]{500,}/g,
    "[binary data]",
  );
  const color = isError ? FG_RED : FG_GRAY;
  let lines = text.split("\n");
  while (lines.length > 0 && !lines[lines.length - 1].trim()) lines.pop();
  if (lines.length > 5) {
    const t = lines.length;
    lines = lines.slice(0, 5);
    lines.push(`${DIM}… (${t - 5} more lines)${RESET}`);
  }
  let truncated = lines.join("\n");
  if (truncated.length > 300)
    truncated = truncated.slice(0, 300) + `${DIM}…${RESET}`;
  if (!truncated.includes("\n"))
    return `  ${prefix} ${color}${truncated}${RESET}`;
  return `  ${prefix}\n${truncated
    .split("\n")
    .map((l) => `  ${color}  ${l}${RESET}`)
    .join("\n")}`;
}

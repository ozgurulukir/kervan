import {
  BOLD,
  DIM,
  FG_BLUE,
  FG_CYAN,
  FG_GREEN,
  FG_MAGENTA,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../colors.js";
import { sanitizeTerminalText } from "../sanitize.js";
import { isShellToolName } from "./shellToolName.js";

export { formatResultText, formatToolResult } from "./toolResultFormatting.js";

export function formatToolUse(toolName: string, input: unknown): string {
  const safeToolName = sanitizeTerminalText(toolName);
  const inp =
    typeof input === "object" && input !== null
      ? (input as Record<string, unknown>)
      : {};

  if (isShellToolName(safeToolName)) {
    const cmd =
      "command" in inp ? sanitizeTerminalText(String(inp.command)) : "";
    const preview = cmd.length > 120 ? cmd.slice(0, 120) + "…" : cmd;
    return `  ${FG_MAGENTA}❯${RESET} ${FG_WHITE}${BOLD}$ ${preview}${RESET}`;
  }
  if (safeToolName === "FileRead" || safeToolName === "Read") {
    const fp =
      "file_path" in inp ? sanitizeTerminalText(String(inp.file_path)) : "";
    return `  ${FG_BLUE}📄${RESET} ${DIM}read${RESET}  ${FG_WHITE}${fp}${RESET}`;
  }
  if (safeToolName === "FileWrite" || safeToolName === "Write") {
    const fp =
      "file_path" in inp ? sanitizeTerminalText(String(inp.file_path)) : "";
    return `  ${FG_GREEN}✏️${RESET}  ${DIM}write${RESET} ${FG_WHITE}${fp}${RESET}`;
  }
  if (safeToolName === "FileEdit" || safeToolName === "Edit") {
    const fp =
      "file_path" in inp ? sanitizeTerminalText(String(inp.file_path)) : "";
    return `  ${FG_YELLOW}✎${RESET}  ${DIM}edit${RESET}  ${FG_WHITE}${fp}${RESET}`;
  }
  if (safeToolName === "Grep" || safeToolName === "GrepTool") {
    const pattern =
      "pattern" in inp ? sanitizeTerminalText(String(inp.pattern)) : "";
    const fp =
      "path" in inp
        ? ` ${DIM}in${RESET} ${sanitizeTerminalText(String(inp.path))}`
        : "";
    return `  ${FG_CYAN}🔍${RESET} ${DIM}grep${RESET}  ${FG_WHITE}/${pattern}/${RESET}${fp}`;
  }
  if (safeToolName === "Glob" || safeToolName === "GlobTool") {
    const pattern =
      "pattern" in inp ? sanitizeTerminalText(String(inp.pattern)) : "";
    return `  ${FG_CYAN}📂${RESET} ${DIM}glob${RESET}  ${FG_WHITE}${pattern}${RESET}`;
  }
  if (safeToolName === "WebFetchTool" || safeToolName === "WebFetch") {
    const url = "url" in inp ? sanitizeTerminalText(String(inp.url)) : "";
    const short = url.length > 80 ? url.slice(0, 80) + "…" : url;
    return `  ${FG_BLUE}🌐${RESET} ${DIM}fetch${RESET} ${FG_WHITE}${short}${RESET}`;
  }
  if (
    safeToolName === "WebSearchTool" ||
    safeToolName === "Search" ||
    safeToolName === "WebSearch"
  ) {
    const q = "query" in inp ? sanitizeTerminalText(String(inp.query)) : "";
    return `  ${FG_BLUE}🔎${RESET} ${DIM}search${RESET} ${FG_WHITE}${q}${RESET}`;
  }
  if (safeToolName === "TodoWriteTool" || safeToolName === "TodoWrite") {
    return `  ${FG_YELLOW}📝${RESET} ${DIM}todo${RESET}  ${FG_WHITE}updating todo list${RESET}`;
  }
  if (safeToolName === "AgentTool" || safeToolName === "Agent") {
    const prompt =
      "prompt" in inp
        ? sanitizeTerminalText(String(inp.prompt)).slice(0, 80)
        : "";
    return `  ${FG_ORANGE}🤖${RESET} ${DIM}agent${RESET} ${FG_WHITE}${prompt}${prompt.length >= 80 ? "…" : ""}${RESET}`;
  }

  const paramKeys = Object.keys(inp);
  const paramPreview =
    paramKeys.length > 0
      ? paramKeys
          .slice(0, 3)
          .map((k) => {
            const v = sanitizeTerminalText(String(inp[k] ?? ""));
            return `${DIM}${sanitizeTerminalText(k)}=${RESET}${v.length > 40 ? v.slice(0, 40) + "…" : v}`;
          })
          .join(" ")
      : "";
  return `  ${FG_MAGENTA}⚡${RESET} ${FG_WHITE}${BOLD}${safeToolName}${RESET} ${paramPreview}`;
}

export function formatPermissionPromptLines(
  toolName: string,
  input: Record<string, unknown> | undefined,
): { headerLine: string; optionsLine: string; safeToolName: string } {
  const safeToolName = sanitizeTerminalText(toolName);
  const inp = input || {};
  const paramPreview = sanitizeTerminalText(
    Object.keys(inp)
      .slice(0, 2)
      .map((k) => {
        const safeKey = sanitizeTerminalText(k);
        const v = sanitizeTerminalText(String(inp[k] ?? ""));
        return `${safeKey}=${v.length > 30 ? v.slice(0, 30) + "…" : v}`;
      })
      .join(", "),
  );
  return {
    safeToolName,
    headerLine: `\n  ${FG_YELLOW}⚠ Permission${RESET}  ${FG_WHITE}${BOLD}${safeToolName}${RESET}  ${DIM}${paramPreview}${RESET}`,
    optionsLine: `    ${FG_GREEN}[y]${RESET} Allow  ${FG_GREEN}[a]${RESET} Always  ${FG_RED}[n]${RESET} Deny`,
  };
}

function fmtMs(ms: number): string {
  return ms < 1000 ? `${ms}ms` : `${(ms / 1000).toFixed(2)}s`;
}

/** Format the per-query debug timing breakdown for `--debug` REPL mode. */
export function formatDebugTimingReport(opts: {
  now: number;
  submitTime: number;
  firstEventTime: number;
  thinkingStartTime: number;
  thinkingEndTime: number;
  toolTimes: Map<string, { name: string; start: number; end: number }>;
}): string {
  const {
    now,
    submitTime,
    firstEventTime,
    thinkingStartTime,
    thinkingEndTime,
    toolTimes,
  } = opts;
  const ttfb = firstEventTime ? fmtMs(firstEventTime - submitTime) : "n/a";
  const lines = [
    `\n  ${FG_YELLOW}${BOLD}⏱ Debug Timing (first query)${RESET}`,
    `    ${FG_WHITE}Total wall time:${RESET}    ${FG_CYAN}${fmtMs(now - submitTime)}${RESET}`,
    `    ${FG_WHITE}TTFB (first byte):${RESET}  ${FG_CYAN}${ttfb}${RESET}`,
  ];
  if (thinkingStartTime > 0) {
    const dur =
      thinkingEndTime > 0 ? fmtMs(thinkingEndTime - thinkingStartTime) : "n/a";
    lines.push(
      `    ${FG_WHITE}Thinking:${RESET}           ${FG_CYAN}${dur}${RESET}`,
    );
  }
  if (thinkingEndTime > 0) {
    lines.push(
      `    ${FG_WHITE}Generation:${RESET}         ${FG_CYAN}${fmtMs(now - thinkingEndTime)}${RESET}`,
    );
  }
  let toolTotal = 0;
  const breakdown: string[] = [];
  for (const [, t] of toolTimes) {
    if (t.end > 0) {
      const dur = t.end - t.start;
      toolTotal += dur;
      breakdown.push(
        `    ${FG_WHITE}${t.name}${RESET}  ${FG_CYAN}${fmtMs(dur)}${RESET}`,
      );
    }
  }
  if (breakdown.length > 0) {
    lines.push(
      `    ${FG_WHITE}Tools total:${RESET}        ${FG_CYAN}${fmtMs(toolTotal)}${RESET}`,
      ...breakdown,
    );
  }
  lines.push("");
  return lines.join("\n");
}

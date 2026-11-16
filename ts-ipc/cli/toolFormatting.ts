import {
  BOLD,
  DIM,
  FG_BLUE,
  FG_CYAN,
  FG_GREEN,
  FG_MAGENTA,
  FG_ORANGE,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../colors.js";

export { formatResultText, formatToolResult } from "./toolResultFormatting.js";

export function formatToolUse(toolName: string, input: unknown): string {
  const inp =
    typeof input === "object" && input !== null
      ? (input as Record<string, unknown>)
      : {};

  if (toolName === "Bash") {
    const cmd = "command" in inp ? String(inp.command) : "";
    const preview = cmd.length > 120 ? cmd.slice(0, 120) + "…" : cmd;
    return `  ${FG_MAGENTA}❯${RESET} ${FG_WHITE}${BOLD}$ ${preview}${RESET}`;
  }
  if (toolName === "FileRead" || toolName === "Read") {
    const fp = "file_path" in inp ? String(inp.file_path) : "";
    return `  ${FG_BLUE}📄${RESET} ${DIM}read${RESET}  ${FG_WHITE}${fp}${RESET}`;
  }
  if (toolName === "FileWrite" || toolName === "Write") {
    const fp = "file_path" in inp ? String(inp.file_path) : "";
    return `  ${FG_GREEN}✏️${RESET}  ${DIM}write${RESET} ${FG_WHITE}${fp}${RESET}`;
  }
  if (toolName === "FileEdit" || toolName === "Edit") {
    const fp = "file_path" in inp ? String(inp.file_path) : "";
    return `  ${FG_YELLOW}✎${RESET}  ${DIM}edit${RESET}  ${FG_WHITE}${fp}${RESET}`;
  }
  if (toolName === "Grep" || toolName === "GrepTool") {
    const pattern = "pattern" in inp ? String(inp.pattern) : "";
    const fp = "path" in inp ? ` ${DIM}in${RESET} ${String(inp.path)}` : "";
    return `  ${FG_CYAN}🔍${RESET} ${DIM}grep${RESET}  ${FG_WHITE}/${pattern}/${RESET}${fp}`;
  }
  if (toolName === "Glob" || toolName === "GlobTool") {
    const pattern = "pattern" in inp ? String(inp.pattern) : "";
    return `  ${FG_CYAN}📂${RESET} ${DIM}glob${RESET}  ${FG_WHITE}${pattern}${RESET}`;
  }
  if (toolName === "WebFetchTool" || toolName === "WebFetch") {
    const url = "url" in inp ? String(inp.url) : "";
    const short = url.length > 80 ? url.slice(0, 80) + "…" : url;
    return `  ${FG_BLUE}🌐${RESET} ${DIM}fetch${RESET} ${FG_WHITE}${short}${RESET}`;
  }
  if (
    toolName === "WebSearchTool" ||
    toolName === "Search" ||
    toolName === "WebSearch"
  ) {
    const q = "query" in inp ? String(inp.query) : "";
    return `  ${FG_BLUE}🔎${RESET} ${DIM}search${RESET} ${FG_WHITE}${q}${RESET}`;
  }
  if (toolName === "TodoWriteTool" || toolName === "TodoWrite") {
    return `  ${FG_YELLOW}📝${RESET} ${DIM}todo${RESET}  ${FG_WHITE}updating todo list${RESET}`;
  }
  if (toolName === "AgentTool" || toolName === "Agent") {
    const prompt = "prompt" in inp ? String(inp.prompt).slice(0, 80) : "";
    return `  ${FG_ORANGE}🤖${RESET} ${DIM}agent${RESET} ${FG_WHITE}${prompt}${prompt.length >= 80 ? "…" : ""}${RESET}`;
  }

  const paramKeys = Object.keys(inp);
  const paramPreview =
    paramKeys.length > 0
      ? paramKeys
          .slice(0, 3)
          .map((k) => {
            const v = String(inp[k] ?? "");
            return `${DIM}${k}=${RESET}${v.length > 40 ? v.slice(0, 40) + "…" : v}`;
          })
          .join(" ")
      : "";
  return `  ${FG_MAGENTA}⚡${RESET} ${FG_WHITE}${BOLD}${toolName}${RESET} ${paramPreview}`;
}

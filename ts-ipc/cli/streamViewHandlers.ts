/**
 * Per-case stream-event handlers for the interactive CLI (#961, #1015).
 *
 * Split out of `streamView.ts::handleEvent`: each former switch case is a
 * module-level function over the explicit `StreamViewState`, so the
 * dispatch in `streamView.ts` stays a thin guard + delegation table.
 * Bodies are the verbatim case bodies with closure variables rewritten
 * to `state.*` accesses.
 */
import { getCliLogLevel } from "../logger.js";
import { extractAndSaveImages } from "./imageExtract.js";
import { formatToolResult, formatToolUse } from "./toolFormatting.js";
import { renderMarkdownWithSmartui } from "../markdownSmartui.js";
import { sanitizeTerminalText } from "../sanitize.js";
import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GRAY,
  FG_ORANGE,
  ITALIC,
  RESET,
} from "../colors.js";
import type { PermissionRequestEvent, StreamSink } from "./streamView.js";

export interface TurnInfo {
  id: number;
  parent: number | null;
  label: string | null;
  start: number;
}

/** All renderer state formerly held in `createStreamView` closures. */
export interface StreamViewState {
  sink: StreamSink;
  onPermissionRequest: (pr: PermissionRequestEvent) => void;
  reprompt: () => void;
  startSpinner: (msg: string) => void;
  stopSpinner: () => void;
  setSpinnerMessage: (msg: string) => void;
  isStreaming: boolean;
  currentText: string;
  toolCount: number;
  queryStartTime: number;
  thinkingStream: {
    push: (chunk: string) => void;
    flush: () => void;
  };
  pendingTools: Map<string, { name: string; input: unknown }>;
  debugMode: boolean;
  firstQueryDone: boolean;
  debugSubmitTime: number;
  debugFirstEventTime: number;
  debugThinkingStartTime: number;
  debugThinkingEndTime: number;
  debugToolTimes: Map<string, { name: string; start: number; end: number }>;
  turnStack: TurnInfo[];
  cumulativeInputTokens: number;
  cumulativeCostUsd: number;
  CONTEXT_WINDOW: number;
}

export function turnPrefix(state: StreamViewState): string {
  if (state.turnStack.length === 0) return "";
  return state.turnStack.map(() => "│ ").join("");
}

export function formatTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(n);
}

export function resetDebugTimers(state: StreamViewState): void {
  state.debugSubmitTime = 0;
  state.debugFirstEventTime = 0;
  state.debugThinkingStartTime = 0;
  state.debugThinkingEndTime = 0;
  state.debugToolTimes.clear();
}

export function handleAssistantChunk(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  state.stopSpinner();
  const content = (event as { content: string }).content;
  if (!state.isStreaming) {
    state.isStreaming = true;
  }
  // Debug: record TTFB and end of thinking phase
  if (state.debugMode && !state.firstQueryDone) {
    const now = Date.now();
    if (!state.debugFirstEventTime) state.debugFirstEventTime = now;
    if (state.debugThinkingStartTime > 0 && !state.debugThinkingEndTime) {
      state.debugThinkingEndTime = now;
    }
  }
  state.currentText += content;
}

export function handleThinkingChunk(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  state.stopSpinner();
  const content = (event as { content: string }).content;
  if (!state.isStreaming) {
    state.sink.write(`\n${FG_GRAY}${ITALIC}💭 Thinking...${RESET}\n`);
    state.isStreaming = true;
  }
  // Debug: record TTFB and thinking start
  if (state.debugMode && !state.firstQueryDone) {
    const now = Date.now();
    if (!state.debugFirstEventTime) state.debugFirstEventTime = now;
    if (!state.debugThinkingStartTime) state.debugThinkingStartTime = now;
  }
  state.thinkingStream.push(content);
}

export function handleToolUse(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  state.stopSpinner();
  if (state.isStreaming) {
    // Debug: if thinking was ongoing, mark end of thinking at tool_use
    if (
      state.debugMode &&
      !state.firstQueryDone &&
      state.debugThinkingStartTime > 0 &&
      !state.debugThinkingEndTime
    ) {
      state.debugThinkingEndTime = Date.now();
    }
    // Flush accumulated text before showing tool use
    if (state.currentText.trim()) {
      state.sink.write(
        `\n${turnPrefix(state)}${FG_ORANGE}${BOLD}Kervan${RESET}\n`,
      );
      const renderedLines = renderMarkdownWithSmartui(
        sanitizeTerminalText(state.currentText),
      ).split("\n");
      state.sink.write(
        renderedLines.map((l) => turnPrefix(state) + l).join("\n"),
      );
      state.sink.write("\n");
      state.currentText = "";
    }
    state.isStreaming = false;
  }
  state.toolCount++;
  const tu = event as {
    tool_name: string;
    input: unknown;
    tool_use_id: string;
  };
  state.pendingTools.set(tu.tool_use_id, {
    name: tu.tool_name,
    input: tu.input,
  });
  // Debug: record tool start time
  if (state.debugMode && !state.firstQueryDone) {
    state.debugToolTimes.set(tu.tool_use_id, {
      name: tu.tool_name,
      start: Date.now(),
      end: 0,
    });
  }
  state.sink.log(turnPrefix(state) + formatToolUse(tu.tool_name, tu.input));
  state.startSpinner(`${tu.tool_name}…`);
}

export function handleToolResult(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  state.stopSpinner();
  const tr = event as {
    tool_use_id: string;
    output: unknown;
    is_error: boolean;
  };
  // Debug: record tool end time
  if (
    state.debugMode &&
    !state.firstQueryDone &&
    state.debugToolTimes.has(tr.tool_use_id)
  ) {
    const entry = state.debugToolTimes.get(tr.tool_use_id)!;
    entry.end = Date.now();
  }
  const toolInfo = state.pendingTools.get(tr.tool_use_id);
  state.pendingTools.delete(tr.tool_use_id);
  // Extract & save any image content blocks from tool output
  extractAndSaveImages(tr.output);
  const logLevel = getCliLogLevel();
  // quiet: skip all tool results; normal: skip success results
  if (logLevel === "quiet") return;
  if (logLevel === "normal" && !tr.is_error) return;
  state.sink.log(
    turnPrefix(state) +
      formatToolResult(tr.output, tr.is_error, toolInfo?.name, toolInfo?.input),
  );
}

export function handleTurnStart(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  const t = event as {
    turn_id: number;
    parent_turn_id: number | null;
    agent_label: string | null;
  };
  state.turnStack.push({
    id: t.turn_id,
    parent: t.parent_turn_id ?? null,
    label: t.agent_label ?? null,
    start: Date.now(),
  });
  const depthBar =
    state.turnStack.length > 1
      ? state.turnStack
          .slice(0, -1)
          .map(() => "│ ")
          .join("")
      : "";
  const which =
    t.parent_turn_id != null
      ? `Subagent Turn ${t.turn_id}`
      : `Turn ${t.turn_id}`;
  const labelText = t.agent_label ? ` ${FG_GRAY}${t.agent_label}${RESET}` : "";
  state.sink.log(`${depthBar}${FG_ORANGE}┌─ ${which}${labelText}${RESET}`);
}

export function handleTurnEnd(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  const t = event as {
    turn_id: number;
    duration_ms: number;
    tool_count: number;
    input_tokens: number;
    output_tokens: number;
  };
  state.turnStack.pop();
  const depthBar = state.turnStack.map(() => "│ ").join("");
  const seconds = (t.duration_ms / 1000).toFixed(1);
  const totalTok = t.input_tokens + t.output_tokens;
  state.cumulativeInputTokens += t.input_tokens;
  state.sink.log(
    `${depthBar}${FG_ORANGE}└─ Turn ${t.turn_id} done${RESET} ${DIM}${t.tool_count} tools, ${seconds}s, ${formatTokens(totalTok)} tokens${RESET}`,
  );
}

export function handleProgress(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  const pg = event as {
    tool_use_id: string;
    data: Record<string, unknown>;
  };
  const msg = String(pg.data?.message ?? "");
  // Highlight compaction events prominently
  if (msg.toLowerCase().includes("compact")) {
    state.stopSpinner();
    state.sink.log("");
    state.sink.log(`${FG_CYAN}━━━━━ 📦 ${msg} ━━━━━${RESET}`);
    state.sink.log("");
    return;
  }
  const info = pg.data?.sub_agent_tool || pg.data?.percent || msg || "";
  state.setSpinnerMessage(`${info}`);
}

export function handlePermissionRequest(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  state.stopSpinner();
  if (state.isStreaming) {
    state.sink.write("\n");
    state.isStreaming = false;
  }
  const pr = event as unknown as PermissionRequestEvent;

  state.onPermissionRequest(pr);
}

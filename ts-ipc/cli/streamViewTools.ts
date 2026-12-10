/**
 * Tool-event handlers for the interactive CLI (#1023): tool_use,
 * tool_result, and progress. Bodies are verbatim moves from
 * `streamViewHandlers.ts` over the explicit `StreamViewState`.
 */
import { getCliLogLevel } from "../logger.js";
import { extractAndSaveImages } from "./imageExtract.js";
import { formatToolResult, formatToolUse } from "./toolFormatting.js";
import { renderMarkdownWithSmartui } from "../markdownSmartui.js";
import { sanitizeTerminalText } from "../sanitize.js";
import { BOLD, FG_CYAN, FG_ORANGE, RESET } from "../colors.js";
import { turnPrefix, type StreamViewState } from "./streamViewHandlers.js";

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

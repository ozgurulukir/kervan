/**
 * Text-stream handlers for the interactive CLI (#1023): assistant and
 * thinking chunks. Bodies are verbatim moves from
 * `streamViewHandlers.ts` over the explicit `StreamViewState`.
 */
import { FG_GRAY, ITALIC, RESET } from "../colors.js";
import type { StreamViewState } from "./streamViewHandlers.js";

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

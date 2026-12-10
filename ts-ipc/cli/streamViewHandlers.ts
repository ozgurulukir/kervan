/**
 * Shared stream-view state and helpers for the interactive CLI
 * (#961, #1015, #1023).
 *
 * Per-case handlers live by family in `streamViewText.ts` (assistant /
 * thinking chunks), `streamViewTools.ts` (tool_use / tool_result /
 * progress), and `streamViewTurns.ts` (turn_start / turn_end /
 * permission_request) over the explicit `StreamViewState` declared
 * here; `streamView.ts` owns state creation and the dispatch table.
 * This module holds only the state model plus the helpers every
 * family shares (`turnPrefix`, `formatTokens`, `resetDebugTimers`).
 */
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

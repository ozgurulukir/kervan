/**
 * Turn-lifecycle handlers for the interactive CLI (#1023): turn_start,
 * turn_end, and permission_request. Bodies are verbatim moves from
 * `streamViewHandlers.ts` over the explicit `StreamViewState`.
 */
import { DIM, FG_GRAY, FG_ORANGE, RESET } from "../colors.js";
import { formatTokens, type StreamViewState } from "./streamViewHandlers.js";
import type { PermissionRequestEvent } from "./streamView.js";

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

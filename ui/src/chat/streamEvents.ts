/** Per-tab stream event application (#726, #764, #1164). Owner tab only. */
import { makeId } from "./ids";
import {
  addPermissionBlock,
  addToolUseBlock,
  appendTextChunk,
  appendThinkingChunk,
  assistantBlocks,
  assistantRow,
  endThinking,
  findToolCard,
  flushStreamingBlocks,
} from "./frameModel";
import { resetTurnState } from "./turnState";
import type { ChatTab, StatsInfo } from "./types";

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object"
    ? (value as Record<string, unknown>)
    : {};
}

function textValue(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function numberValue(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value)
    ? value
    : undefined;
}

export function applyStreamEvent(tab: ChatTab, rawEvent: unknown): void {
  const event = asRecord(rawEvent);
  switch (event.type) {
    case "assistant_chunk": {
      endThinking(tab);
      appendTextChunk(tab, textValue(event.content));
      tab.isStreaming = true;
      tab.lastStreamType = "chunk";
      break;
    }
    case "thinking_chunk": {
      appendThinkingChunk(tab, textValue(event.content));
      tab.isStreaming = true;
      break;
    }
    case "tool_use": {
      flushStreamingBlocks(tab);
      tab.currentText = "";
      tab.thinkingText = "";
      if (tab.lastStreamType !== "tool_use") {
        tab.loopNum += 1;
        tab.loopToolCount = 0;
        assistantBlocks(tab).push({
          kind: "loop",
          id: makeId("loop"),
          loop: tab.loopNum,
        });
      }
      tab.loopToolCount += 1;
      tab.lastStreamType = "tool_use";
      tab.pendingUserRowId = null;
      tab.toolCount += 1;
      const toolUseId = String(event.tool_use_id ?? makeId("toolcall"));
      addToolUseBlock(tab, {
        toolUseId,
        name: String(event.tool_name ?? ""),
        input: asRecord(event.input),
        status: "running",
      });
      break;
    }
    case "tool_result": {
      tab.lastStreamType = "tool_result";
      const id = String(event.tool_use_id ?? "");
      const isError = Boolean(event.is_error);
      const card = findToolCard(tab, id) ?? tab.pendingTools[id];
      if (card) {
        card.status = isError ? "error" : "ok";
        card.output = event.output;
        card.isError = isError;
        card.retiredLabel = undefined;
      }
      delete tab.pendingTools[id];
      break;
    }
    case "permission_request": {
      addPermissionBlock(tab, {
        toolUseId: String(event.tool_use_id ?? ""),
        toolName: String(event.tool_name ?? ""),
        input: asRecord(event.input),
        targetPath:
          typeof event.target_path === "string" && event.target_path
            ? event.target_path
            : undefined,
      });
      break;
    }
    case "result": {
      const cost = numberValue(event.total_cost_usd);
      if (cost !== undefined) tab.totalCost = cost;
      flushStreamingBlocks(tab);
      const row = assistantRow(tab, false);
      const usage = asRecord(event.usage);
      const inputTokens = numberValue(usage.input_tokens);
      const outputTokens = numberValue(usage.output_tokens);
      const stats: StatsInfo = { toolCount: tab.toolCount };
      if (inputTokens !== undefined && inputTokens > 0)
        stats.inputTokens = inputTokens;
      if (outputTokens !== undefined && outputTokens > 0)
        stats.outputTokens = outputTokens;
      if (cost !== undefined && cost > 0) stats.costUsd = cost;
      if (tab.queryStartTime > 0)
        stats.seconds = (Date.now() - tab.queryStartTime) / 1000;
      if (row && row.kind === "assistant") {
        if (
          stats.toolCount > 0 ||
          stats.inputTokens !== undefined ||
          stats.outputTokens !== undefined ||
          stats.costUsd !== undefined ||
          stats.seconds !== undefined
        ) {
          row.blocks.push({ kind: "stats", id: makeId("stats"), stats });
        }
      }
      resetTurnState(tab, "No result reported");
      tab.isBusy = false;
      break;
    }
    case "error": {
      const blocks = assistantBlocks(tab);
      blocks.push({
        kind: "error",
        id: makeId("error"),
        code: String(event.code ?? "Error"),
        message: String(event.message ?? ""),
      });
      flushStreamingBlocks(tab);
      resetTurnState(tab);
      tab.isBusy = false;
      break;
    }
    case "state_update": {
      const patch = asRecord(event.patch ?? event);
      const cost = numberValue(patch.total_cost_usd);
      if (cost !== undefined) tab.totalCost = cost;
      if (typeof patch.model === "string") tab.model = patch.model;
      if (typeof patch.active_model === "string")
        tab.model = patch.active_model;
      break;
    }
    case "model_fallback": {
      assistantBlocks(tab).push({
        kind: "model_fallback",
        id: makeId("fallback"),
        from: String(event.from_model ?? ""),
        to: String(event.to_model ?? ""),
      });
      break;
    }
    default:
      break;
  }
}

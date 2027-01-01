/**
 * Result-family stream-event handlers for the interactive CLI (#961, #1015).
 *
 * Split out of `streamView.ts::handleEvent` alongside
 * `streamViewHandlers.ts`; see that file for the state model.
 */
import { formatDebugTimingReport } from "./toolFormatting.js";
import { renderMarkdownWithSmartui } from "../markdownSmartui.js";
import { sanitizeTerminalText } from "../sanitize.js";
import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GRAY,
  FG_MAGENTA,
  FG_ORANGE,
  FG_RED,
  FG_YELLOW,
  RESET,
} from "../colors.js";
import {
  clearTurnLifecycleState,
  flushStreamingText,
  formatTokens,
  resetDebugTimers,
  type StreamViewState,
} from "./streamViewHandlers.js";

export function handleResult(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  state.stopSpinner();
  if (state.isStreaming) {
    // Render accumulated assistant text through Markdown renderer
    state.sink.write(`\n${FG_ORANGE}${BOLD}Kervan${RESET}\n`);
    state.sink.write(
      renderMarkdownWithSmartui(sanitizeTerminalText(state.currentText)),
    );
    state.sink.write("\n");
    state.isStreaming = false;
  } else if (
    state.queryStartTime > 0 &&
    !state.currentText.trim() &&
    state.toolCount === 0
  ) {
    // AI returned without any text or tool use — show a hint
    const r = event as { status?: string };
    if (r.status === "complete") {
      state.sink.log(
        `\n${DIM}  (empty response — try rephrasing or providing more context)${RESET}\n`,
      );
    }
  }
  // Only show stats bar for actual queries (skip stale/duplicate events)
  if (state.queryStartTime > 0) {
    const result = event as {
      status: string;
      num_turns: number;
      duration_ms: number;
      usage?: { input_tokens: number; output_tokens: number };
      total_cost_usd?: number;
    };
    if (result.status === "partial") {
      state.sink.log(
        `\n${FG_YELLOW}${BOLD}Partial${RESET}${FG_YELLOW}: run finished with unresolved tool failures — see the final answer${RESET}\n`,
      );
    }
    const elapsed = Date.now() - state.queryStartTime;
    const elapsedStr =
      elapsed >= 60000
        ? `${(elapsed / 60000).toFixed(1)}m`
        : `${(elapsed / 1000).toFixed(1)}s`;

    // Build a clean stats line with separators
    const statParts: string[] = [];
    if (state.toolCount > 0) {
      statParts.push(
        `${FG_MAGENTA}⚡ ${state.toolCount} tool${state.toolCount > 1 ? "s" : ""}${RESET}`,
      );
    }
    if (
      result.usage &&
      (result.usage.input_tokens > 0 || result.usage.output_tokens > 0)
    ) {
      const inp =
        result.usage.input_tokens >= 1000
          ? `${(result.usage.input_tokens / 1000).toFixed(1)}k`
          : `${result.usage.input_tokens}`;
      const out =
        result.usage.output_tokens >= 1000
          ? `${(result.usage.output_tokens / 1000).toFixed(1)}k`
          : `${result.usage.output_tokens}`;
      statParts.push(`${FG_CYAN}↑${inp} ↓${out}${RESET}`);
    }
    if (result.total_cost_usd && result.total_cost_usd > 0) {
      statParts.push(
        `${FG_YELLOW}$${result.total_cost_usd.toFixed(4)}${RESET}`,
      );
    }
    statParts.push(`${FG_GRAY}${elapsedStr}${RESET}`);

    const statsLine = statParts.join(`${FG_GRAY} │ ${RESET}`);
    state.sink.log(
      `\n${FG_GRAY}  ─${RESET} ${statsLine} ${FG_GRAY}─${RESET}\n`,
    );

    // Token/cost status footer. `total_cost_usd` is per-query (the daemon
    // builds a fresh `CostTracker` per `run_query_loop`), so accumulate
    // like `cumulativeInputTokens` in `handleTurnEnd` (#1512). The
    // `queryStartTime > 0` guard above (reset below) keeps a duplicate
    // `result` event from double-counting.
    if (result.total_cost_usd && result.total_cost_usd > 0) {
      state.cumulativeCostUsd += result.total_cost_usd;
    }
    const pct = (
      (state.cumulativeInputTokens / state.CONTEXT_WINDOW) *
      100
    ).toFixed(0);
    const costStr =
      state.cumulativeCostUsd > 0
        ? `  💰 $${state.cumulativeCostUsd.toFixed(4)}`
        : "";
    if (state.cumulativeInputTokens > 0) {
      state.sink.log(
        `${DIM}┃ 🔤 ${formatTokens(state.cumulativeInputTokens)} / ${formatTokens(state.CONTEXT_WINDOW)} (${pct}%)${costStr}${RESET}`,
      );
    }
  }
  // ── Debug timing report (first query only) ──
  if (state.debugMode && !state.firstQueryDone && state.debugSubmitTime > 0) {
    state.firstQueryDone = true;
    state.sink.log(
      formatDebugTimingReport({
        now: Date.now(),
        submitTime: state.debugSubmitTime,
        firstEventTime: state.debugFirstEventTime,
        thinkingStartTime: state.debugThinkingStartTime,
        thinkingEndTime: state.debugThinkingEndTime,
        toolTimes: state.debugToolTimes,
      }),
    );
    resetDebugTimers(state);
  }
  // Always reset state. The turn stack must not survive a terminal
  // result: an aborted turn gets no turn_end, and a stale entry would
  // nest every later turn one level too deep (#1508).
  state.currentText = "";
  state.toolCount = 0;
  state.queryStartTime = 0;
  clearTurnLifecycleState(state);
}

export function handleModelFallback(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  state.stopSpinner();
  flushStreamingText(state);
  const fb = event as { from_model: string; to_model: string };
  state.sink.log("");
  state.sink.log(
    `${FG_YELLOW}🔀 Model fallback: ${fb.from_model} → ${fb.to_model}${RESET}`,
  );
  state.sink.log("");
  state.startSpinner(fb.to_model + "…");
}

export function handleError(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  state.stopSpinner();
  flushStreamingText(state);
  const err = event as { code: string; message: string };
  state.sink.log(
    `\n  ${FG_RED}✗ ${BOLD}${err.code || "Error"}${RESET}${FG_RED}: ${err.message}${RESET}\n`,
  );
  // Fully reset all streaming state to prevent stale echo on next input
  state.currentText = "";
  state.toolCount = 0;
  state.queryStartTime = 0; // mark idle
  clearTurnLifecycleState(state);
}

export function handleCronResult(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  const cr = event as {
    job_id: string;
    job_name: string;
    text: string;
    timestamp: string;
  };
  state.sink.log(
    `\n${FG_CYAN}${BOLD}\u23F0 Cron: ${cr.job_name}${RESET} ${DIM}[${cr.job_id}]${RESET}`,
  );
  const preview =
    cr.text.length > 500 ? cr.text.slice(0, 500) + "..." : cr.text;
  state.sink.log(preview);
  state.sink.log();
  state.reprompt();
}

export function handleWakeResult(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  const wr = event as {
    subscription_id: string;
    subscription_name: string;
    event_kind: string;
    text: string;
    timestamp: string;
  };
  state.sink.log(
    `\n${FG_CYAN}${BOLD}⚡ Wake: ${wr.subscription_name}${RESET} ${DIM}[${wr.event_kind}]${RESET}`,
  );
  const wakePreview =
    wr.text.length > 500 ? wr.text.slice(0, 500) + "..." : wr.text;
  state.sink.log(wakePreview);
  state.sink.log();
  state.reprompt();
}

export function handleStateUpdate(
  state: StreamViewState,
  event: Record<string, unknown>,
): void {
  // Track context token usage for display
  const patch = (event as { patch: Record<string, unknown> }).patch;
  if (patch?.usage) {
    const u = patch.usage as {
      input_tokens?: number;
      output_tokens?: number;
    };
    const total = (u.input_tokens || 0) + (u.output_tokens || 0);
    if (total > 600000) {
      state.sink.log(
        `\n${FG_YELLOW}⚠ Context: ${(total / 1000).toFixed(0)}k tokens — consider /compact${RESET}`,
      );
    }
  }
}

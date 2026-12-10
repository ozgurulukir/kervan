/**
 * Stream-view renderer for the interactive CLI (#961).
 *
 * Extracted from `main()` in `cli.ts`: the `stream/event` notification
 * handler plus every piece of state it renders from (streaming text,
 * thinking stream, tool tracking, turn stack, cumulative token/cost
 * footer, first-query debug timers). Output goes through an injected
 * sink so tests capture lines instead of scraping stdout; the spinner
 * stays the shared `cli/spinner.js` singleton the REPL also drives.
 */
import { getCliLogLevel } from "../logger.js";
import { setSpinnerMessage, startSpinner, stopSpinner } from "./spinner.js";
import { extractAndSaveImages } from "./imageExtract.js";
import {
  formatDebugTimingReport,
  formatToolResult,
  formatToolUse,
} from "./toolFormatting.js";
import {
  createThinkingStream,
  renderMarkdownWithSmartui,
} from "../markdownSmartui.js";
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
  ITALIC,
  RESET,
} from "../colors.js";

export interface StreamSink {
  write(text: string): void;
  log(text?: string): void;
}

export interface PermissionRequestEvent {
  tool_name: string;
  input: Record<string, unknown>;
  tool_use_id: string;
}

export interface StreamViewOptions {
  sink: StreamSink;
  debugMode?: boolean;
  /// Permission prompts need the REPL readline + control channel, which
  /// stay in `cli.ts`; the renderer forwards each request here.
  onPermissionRequest: (pr: PermissionRequestEvent) => void;
  /// `cron_result` / `wake_result` re-show the REPL prompt after printing.
  reprompt: () => void;
}

export interface StreamView {
  handleEvent(params: unknown): void;
  stopTurnStream(): void;
  /// Per-submit reset (text/toolCount/streaming cleared, clock restarted).
  beginTurn(): void;
  /// Abort-path reset (same clears, clock zeroed to mark idle).
  resetTurnState(): void;
  /// Stamp the debug submit time when first-query instrumentation is armed.
  markSubmit(): void;
  resetDebugState(): void;
  debugMode: boolean;
  isStreaming: boolean;
  currentText: string;
  toolCount: number;
  queryStartTime: number;
}

export function createStreamView(options: StreamViewOptions): StreamView {
  const { sink, onPermissionRequest, reprompt } = options;
  let isStreaming = false;
  let currentText = "";
  const thinkingStream = createThinkingStream(
    (s) => sink.write(s),
    FG_GRAY,
    RESET,
  );
  const stopTurnStream = () => {
    stopSpinner();
    thinkingStream.flush();
  };
  let toolCount = 0;
  let queryStartTime = 0;
  // Track tool_use_id → tool_name for smart result formatting
  const pendingTools = new Map<string, { name: string; input: unknown }>();

  // ── Debug timing mode ──
  let debugMode = options.debugMode ?? false;
  let firstQueryDone = false; // only instrument the very first query per session
  // Sub-step timestamps for the current query
  let debugSubmitTime = 0; // when submitMessage was sent
  let debugFirstEventTime = 0; // TTFB: first stream event (thinking_chunk / assistant_chunk)
  let debugThinkingStartTime = 0; // when first thinking_chunk arrived
  let debugThinkingEndTime = 0; // when first assistant_chunk arrived (or tool_use if no assistant_chunk)
  let debugToolTimes = new Map<
    string,
    { name: string; start: number; end: number }
  >();

  function resetDebugTimers() {
    debugSubmitTime = 0;
    debugFirstEventTime = 0;
    debugThinkingStartTime = 0;
    debugThinkingEndTime = 0;
    debugToolTimes.clear();
  }

  // ── Turn stack for nested rendering ──
  type TurnInfo = {
    id: number;
    parent: number | null;
    label: string | null;
    start: number;
  };
  const turnStack: TurnInfo[] = [];
  function turnPrefix(): string {
    if (turnStack.length === 0) return "";
    return turnStack.map(() => "│ ").join("");
  }
  function formatTokens(n: number): string {
    if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
    if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
    return String(n);
  }

  // ── Session-cumulative token/cost tracking ──
  let cumulativeInputTokens = 0;
  let cumulativeCostUsd = 0;
  const CONTEXT_WINDOW = 200_000;

  return {
    handleEvent(params: unknown) {
      const event = params as Record<string, unknown>;
      if (!event || typeof event !== "object") return;
      if (event.type !== "thinking_chunk" && event.type !== "progress")
        thinkingStream.flush();

      switch (event.type) {
        case "assistant_chunk": {
          stopSpinner();
          const content = (event as { content: string }).content;
          if (!isStreaming) {
            isStreaming = true;
          }
          // Debug: record TTFB and end of thinking phase
          if (debugMode && !firstQueryDone) {
            const now = Date.now();
            if (!debugFirstEventTime) debugFirstEventTime = now;
            if (debugThinkingStartTime > 0 && !debugThinkingEndTime) {
              debugThinkingEndTime = now;
            }
          }
          currentText += content;
          break;
        }

        case "thinking_chunk": {
          stopSpinner();
          const content = (event as { content: string }).content;
          if (!isStreaming) {
            sink.write(`\n${FG_GRAY}${ITALIC}💭 Thinking...${RESET}\n`);
            isStreaming = true;
          }
          // Debug: record TTFB and thinking start
          if (debugMode && !firstQueryDone) {
            const now = Date.now();
            if (!debugFirstEventTime) debugFirstEventTime = now;
            if (!debugThinkingStartTime) debugThinkingStartTime = now;
          }
          thinkingStream.push(content);
          break;
        }

        case "tool_use": {
          stopSpinner();
          if (isStreaming) {
            // Debug: if thinking was ongoing, mark end of thinking at tool_use
            if (
              debugMode &&
              !firstQueryDone &&
              debugThinkingStartTime > 0 &&
              !debugThinkingEndTime
            ) {
              debugThinkingEndTime = Date.now();
            }
            // Flush accumulated text before showing tool use
            if (currentText.trim()) {
              sink.write(
                `\n${turnPrefix()}${FG_ORANGE}${BOLD}Kervan${RESET}\n`,
              );
              const renderedLines = renderMarkdownWithSmartui(
                sanitizeTerminalText(currentText),
              ).split("\n");
              sink.write(renderedLines.map((l) => turnPrefix() + l).join("\n"));
              sink.write("\n");
              currentText = "";
            }
            isStreaming = false;
          }
          toolCount++;
          const tu = event as {
            tool_name: string;
            input: unknown;
            tool_use_id: string;
          };
          pendingTools.set(tu.tool_use_id, {
            name: tu.tool_name,
            input: tu.input,
          });
          // Debug: record tool start time
          if (debugMode && !firstQueryDone) {
            debugToolTimes.set(tu.tool_use_id, {
              name: tu.tool_name,
              start: Date.now(),
              end: 0,
            });
          }
          sink.log(turnPrefix() + formatToolUse(tu.tool_name, tu.input));
          startSpinner(`${tu.tool_name}…`);
          break;
        }

        case "tool_result": {
          stopSpinner();
          const tr = event as {
            tool_use_id: string;
            output: unknown;
            is_error: boolean;
          };
          // Debug: record tool end time
          if (
            debugMode &&
            !firstQueryDone &&
            debugToolTimes.has(tr.tool_use_id)
          ) {
            const entry = debugToolTimes.get(tr.tool_use_id)!;
            entry.end = Date.now();
          }
          const toolInfo = pendingTools.get(tr.tool_use_id);
          pendingTools.delete(tr.tool_use_id);
          // Extract & save any image content blocks from tool output
          extractAndSaveImages(tr.output);
          const logLevel = getCliLogLevel();
          // quiet: skip all tool results; normal: skip success results
          if (logLevel === "quiet") break;
          if (logLevel === "normal" && !tr.is_error) break;
          sink.log(
            turnPrefix() +
              formatToolResult(
                tr.output,
                tr.is_error,
                toolInfo?.name,
                toolInfo?.input,
              ),
          );
          break;
        }

        case "turn_start": {
          const t = event as {
            turn_id: number;
            parent_turn_id: number | null;
            agent_label: string | null;
          };
          turnStack.push({
            id: t.turn_id,
            parent: t.parent_turn_id ?? null,
            label: t.agent_label ?? null,
            start: Date.now(),
          });
          const depthBar =
            turnStack.length > 1
              ? turnStack
                  .slice(0, -1)
                  .map(() => "│ ")
                  .join("")
              : "";
          const which =
            t.parent_turn_id != null
              ? `Subagent Turn ${t.turn_id}`
              : `Turn ${t.turn_id}`;
          const labelText = t.agent_label
            ? ` ${FG_GRAY}${t.agent_label}${RESET}`
            : "";
          sink.log(`${depthBar}${FG_ORANGE}┌─ ${which}${labelText}${RESET}`);
          break;
        }

        case "turn_end": {
          const t = event as {
            turn_id: number;
            duration_ms: number;
            tool_count: number;
            input_tokens: number;
            output_tokens: number;
          };
          turnStack.pop();
          const depthBar = turnStack.map(() => "│ ").join("");
          const seconds = (t.duration_ms / 1000).toFixed(1);
          const totalTok = t.input_tokens + t.output_tokens;
          cumulativeInputTokens += t.input_tokens;
          sink.log(
            `${depthBar}${FG_ORANGE}└─ Turn ${t.turn_id} done${RESET} ${DIM}${t.tool_count} tools, ${seconds}s, ${formatTokens(totalTok)} tokens${RESET}`,
          );
          break;
        }

        case "progress": {
          const pg = event as {
            tool_use_id: string;
            data: Record<string, unknown>;
          };
          const msg = String(pg.data?.message ?? "");
          // Highlight compaction events prominently
          if (msg.toLowerCase().includes("compact")) {
            stopSpinner();
            sink.log("");
            sink.log(`${FG_CYAN}━━━━━ 📦 ${msg} ━━━━━${RESET}`);
            sink.log("");
            break;
          }
          const info = pg.data?.sub_agent_tool || pg.data?.percent || msg || "";
          setSpinnerMessage(`${info}`);
          break;
        }

        case "permission_request": {
          stopSpinner();
          if (isStreaming) {
            sink.write("\n");
            isStreaming = false;
          }
          const pr = event as unknown as PermissionRequestEvent;

          onPermissionRequest(pr);
          break;
        }

        case "result": {
          stopSpinner();
          if (isStreaming) {
            // Render accumulated assistant text through Markdown renderer
            sink.write(`\n${FG_ORANGE}${BOLD}Kervan${RESET}\n`);
            sink.write(
              renderMarkdownWithSmartui(sanitizeTerminalText(currentText)),
            );
            sink.write("\n");
            isStreaming = false;
          } else if (
            queryStartTime > 0 &&
            !currentText.trim() &&
            toolCount === 0
          ) {
            // AI returned without any text or tool use — show a hint
            const r = event as { status?: string };
            if (r.status === "complete") {
              sink.log(
                `\n${DIM}  (empty response — try rephrasing or providing more context)${RESET}\n`,
              );
            }
          }
          // Only show stats bar for actual queries (skip stale/duplicate events)
          if (queryStartTime > 0) {
            const result = event as {
              status: string;
              num_turns: number;
              duration_ms: number;
              usage?: { input_tokens: number; output_tokens: number };
              total_cost_usd?: number;
            };
            const elapsed = Date.now() - queryStartTime;
            const elapsedStr =
              elapsed >= 60000
                ? `${(elapsed / 60000).toFixed(1)}m`
                : `${(elapsed / 1000).toFixed(1)}s`;

            // Build a clean stats line with separators
            const statParts: string[] = [];
            if (toolCount > 0) {
              statParts.push(
                `${FG_MAGENTA}⚡ ${toolCount} tool${toolCount > 1 ? "s" : ""}${RESET}`,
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
            sink.log(
              `\n${FG_GRAY}  ─${RESET} ${statsLine} ${FG_GRAY}─${RESET}\n`,
            );

            // Token/cost status footer
            if (result.total_cost_usd && result.total_cost_usd > 0) {
              cumulativeCostUsd = result.total_cost_usd;
            }
            const pct = (
              (cumulativeInputTokens / CONTEXT_WINDOW) *
              100
            ).toFixed(0);
            const costStr =
              cumulativeCostUsd > 0
                ? `  💰 $${cumulativeCostUsd.toFixed(4)}`
                : "";
            if (cumulativeInputTokens > 0) {
              sink.log(
                `${DIM}┃ 🔤 ${formatTokens(cumulativeInputTokens)} / ${formatTokens(CONTEXT_WINDOW)} (${pct}%)${costStr}${RESET}`,
              );
            }
          }
          // ── Debug timing report (first query only) ──
          if (debugMode && !firstQueryDone && debugSubmitTime > 0) {
            firstQueryDone = true;
            sink.log(
              formatDebugTimingReport({
                now: Date.now(),
                submitTime: debugSubmitTime,
                firstEventTime: debugFirstEventTime,
                thinkingStartTime: debugThinkingStartTime,
                thinkingEndTime: debugThinkingEndTime,
                toolTimes: debugToolTimes,
              }),
            );
            resetDebugTimers();
          }
          // Always reset state
          currentText = "";
          toolCount = 0;
          queryStartTime = 0;
          break;
        }

        case "model_fallback": {
          stopSpinner();
          if (isStreaming) {
            sink.write("\n");
            isStreaming = false;
          }
          const fb = event as { from_model: string; to_model: string };
          sink.log("");
          sink.log(
            `${FG_YELLOW}🔀 Model fallback: ${fb.from_model} → ${fb.to_model}${RESET}`,
          );
          sink.log("");
          startSpinner(fb.to_model + "…");
          break;
        }

        case "error": {
          stopSpinner();
          if (isStreaming) {
            sink.write("\n");
            isStreaming = false;
          }
          const err = event as { code: string; message: string };
          sink.log(
            `\n  ${FG_RED}✗ ${BOLD}${err.code || "Error"}${RESET}${FG_RED}: ${err.message}${RESET}\n`,
          );
          // Fully reset all streaming state to prevent stale echo on next input
          currentText = "";
          toolCount = 0;
          queryStartTime = 0; // mark idle
          break;
        }
        case "cron_result": {
          const cr = event as {
            job_id: string;
            job_name: string;
            text: string;
            timestamp: string;
          };
          sink.log(
            `\n${FG_CYAN}${BOLD}\u23F0 Cron: ${cr.job_name}${RESET} ${DIM}[${cr.job_id}]${RESET}`,
          );
          const preview =
            cr.text.length > 500 ? cr.text.slice(0, 500) + "..." : cr.text;
          sink.log(preview);
          sink.log();
          reprompt();
          break;
        }
        case "wake_result": {
          const wr = event as {
            subscription_id: string;
            subscription_name: string;
            event_kind: string;
            text: string;
            timestamp: string;
          };
          sink.log(
            `\n${FG_CYAN}${BOLD}⚡ Wake: ${wr.subscription_name}${RESET} ${DIM}[${wr.event_kind}]${RESET}`,
          );
          const wakePreview =
            wr.text.length > 500 ? wr.text.slice(0, 500) + "..." : wr.text;
          sink.log(wakePreview);
          sink.log();
          reprompt();
          break;
        }
        case "state_update": {
          // Track context token usage for display
          const patch = (event as { patch: Record<string, unknown> }).patch;
          if (patch?.usage) {
            const u = patch.usage as {
              input_tokens?: number;
              output_tokens?: number;
            };
            const total = (u.input_tokens || 0) + (u.output_tokens || 0);
            if (total > 600000) {
              sink.log(
                `\n${FG_YELLOW}⚠ Context: ${(total / 1000).toFixed(0)}k tokens — consider /compact${RESET}`,
              );
            }
          }
          break;
        }
      }
    },
    stopTurnStream,
    beginTurn() {
      currentText = "";
      isStreaming = false;
      toolCount = 0;
      queryStartTime = Date.now();
    },
    resetTurnState() {
      currentText = "";
      isStreaming = false;
      toolCount = 0;
      queryStartTime = 0;
    },
    markSubmit() {
      if (debugMode && !firstQueryDone) {
        resetDebugTimers();
        debugSubmitTime = Date.now();
      }
    },
    resetDebugState() {
      firstQueryDone = false;
      resetDebugTimers();
    },
    get debugMode() {
      return debugMode;
    },
    set debugMode(v: boolean) {
      debugMode = v;
    },
    get isStreaming() {
      return isStreaming;
    },
    set isStreaming(v: boolean) {
      isStreaming = v;
    },
    get currentText() {
      return currentText;
    },
    set currentText(v: string) {
      currentText = v;
    },
    get toolCount() {
      return toolCount;
    },
    set toolCount(v: number) {
      toolCount = v;
    },
    get queryStartTime() {
      return queryStartTime;
    },
    set queryStartTime(v: number) {
      queryStartTime = v;
    },
  };
}

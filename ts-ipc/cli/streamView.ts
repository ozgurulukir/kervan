/**
 * Stream-view renderer for the interactive CLI (#961).
 *
 * Extracted from `main()` in `cli.ts`: the `stream/event` notification
 * handler plus every piece of state it renders from (streaming text,
 * thinking stream, tool tracking, turn stack, cumulative token/cost
 * footer, first-query debug timers). Output goes through an injected
 * sink and the spinner through injected functions (defaulting to the
 * shared `cli/spinner.js` singleton the REPL also drives), so tests
 * capture everything the renderer emits. Per-case rendering lives in
 * `streamViewText.ts` / `streamViewTools.ts` / `streamViewTurns.ts` /
 * `streamViewResult.ts` over the explicit `StreamViewState` (#1015,
 * #1023); this module owns state creation and the dispatch table.
 */
import { createThinkingStream } from "../markdownSmartui.js";
import { FG_GRAY, RESET } from "../colors.js";
import { setSpinnerMessage, startSpinner, stopSpinner } from "./spinner.js";
import {
  clearTurnLifecycleState,
  resetDebugTimers,
  type StreamViewState,
} from "./streamViewHandlers.js";
import { handleAssistantChunk, handleThinkingChunk } from "./streamViewText.js";
import {
  handleProgress,
  handleToolResult,
  handleToolUse,
} from "./streamViewTools.js";
import {
  handlePermissionRequest,
  handleTurnEnd,
  handleTurnStart,
} from "./streamViewTurns.js";
import {
  handleCronResult,
  handleError,
  handleModelFallback,
  handleResult,
  handleStateUpdate,
  handleWakeResult,
} from "./streamViewResult.js";

export interface StreamSink {
  write(text: string): void;
  log(text?: string): void;
}

export interface PermissionRequestEvent {
  tool_name: string;
  input: Record<string, unknown>;
  tool_use_id: string;
}

/// Spinner driver triple, injected as one object so a partial fake can
/// never silently mix fake and real drivers (#1023): production shares
/// the `cli/spinner.js` singleton the REPL also drives (splitting
/// start/stop across instances would desync them), tests record calls
/// on a complete fake instead of writing to stderr (#1016).
export interface SpinnerDriver {
  start: (msg: string) => void;
  stop: () => void;
  setMessage: (msg: string) => void;
}

export interface StreamViewOptions {
  sink: StreamSink;
  debugMode?: boolean;
  /// Permission prompts need the REPL readline + control channel, which
  /// stay in `cli.ts`; the renderer forwards each request here.
  onPermissionRequest: (pr: PermissionRequestEvent) => void;
  /// `cron_result` / `wake_result` re-show the REPL prompt after printing.
  reprompt: () => void;
  /// All-or-none spinner injection (#1023); omit to drive the shared
  /// `cli/spinner.js` singleton.
  spinner?: SpinnerDriver;
}

export interface StreamView {
  handleEvent(params: unknown): void;
  stopTurnStream(): void;
  /// Per-submit reset (text/toolCount/streaming cleared, clock restarted).
  beginTurn(): void;
  /// Abort-path reset (same clears, clock zeroed to mark idle).
  resetTurnState(): void;
  /// Failed-submit teardown: stop the spinner/stream and idle the turn
  /// (`resetTurnState`) so a rejected `submitMessage` leaves no active
  /// turn behind (#1509).
  failTurn(): void;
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
  // All-or-none (#1023): the injected driver is used as a whole, or the
  // shared singleton drives every hook. State stays flat internally so
  // handlers keep calling `state.startSpinner` etc.
  const spinner: SpinnerDriver = options.spinner ?? {
    start: startSpinner,
    stop: stopSpinner,
    setMessage: setSpinnerMessage,
  };
  const state: StreamViewState = {
    sink,
    onPermissionRequest,
    reprompt,
    startSpinner: spinner.start,
    stopSpinner: spinner.stop,
    setSpinnerMessage: spinner.setMessage,
    isStreaming: false,
    currentText: "",
    // Track tool_use_id → tool_name for smart result formatting
    toolCount: 0,
    queryStartTime: 0,
    thinkingStream: createThinkingStream((s) => sink.write(s), FG_GRAY, RESET),
    pendingTools: new Map(),
    debugMode: options.debugMode ?? false,
    firstQueryDone: false, // only instrument the very first query per session
    debugSubmitTime: 0, // when submitMessage was sent
    debugFirstEventTime: 0, // TTFB: first stream event (thinking_chunk / assistant_chunk)
    debugThinkingStartTime: 0, // when first thinking_chunk arrived
    debugThinkingEndTime: 0, // when first assistant_chunk arrived (or tool_use if no assistant_chunk)
    debugToolTimes: new Map(),
    turnStack: [],
    cumulativeInputTokens: 0,
    cumulativeCostUsd: 0,
    CONTEXT_WINDOW: 200_000,
  };

  const stopTurnStream = () => {
    state.stopSpinner();
    state.thinkingStream.flush();
  };

  const resetTurnState = () => {
    state.currentText = "";
    state.isStreaming = false;
    state.toolCount = 0;
    state.queryStartTime = 0;
    // Abort path: drop the aborted turn's stack/pending tools now so
    // the daemon's late terminal result cannot render under it (#1508).
    clearTurnLifecycleState(state);
  };

  return {
    handleEvent(params: unknown) {
      const event = params as Record<string, unknown>;
      if (!event || typeof event !== "object") return;
      if (event.type !== "thinking_chunk" && event.type !== "progress")
        state.thinkingStream.flush();

      switch (event.type) {
        case "assistant_chunk":
          handleAssistantChunk(state, event);
          break;
        case "thinking_chunk":
          handleThinkingChunk(state, event);
          break;
        case "tool_use":
          handleToolUse(state, event);
          break;
        case "tool_result":
          handleToolResult(state, event);
          break;
        case "turn_start":
          handleTurnStart(state, event);
          break;
        case "turn_end":
          handleTurnEnd(state, event);
          break;
        case "progress":
          handleProgress(state, event);
          break;
        case "permission_request":
          handlePermissionRequest(state, event);
          break;
        case "result":
          handleResult(state, event);
          break;
        case "model_fallback":
          handleModelFallback(state, event);
          break;
        case "error":
          handleError(state, event);
          break;
        case "cron_result":
          handleCronResult(state, event);
          break;
        case "wake_result":
          handleWakeResult(state, event);
          break;
        case "state_update":
          handleStateUpdate(state, event);
          break;
        default:
          break;
      }
    },
    stopTurnStream,
    beginTurn() {
      state.currentText = "";
      state.isStreaming = false;
      state.toolCount = 0;
      state.queryStartTime = Date.now();
      // A previous turn may have ended without turn_end (abort): never
      // carry its stack or pending tools into the new turn (#1508).
      clearTurnLifecycleState(state);
    },
    resetTurnState,
    failTurn() {
      // A submitMessage RPC that rejects never started a turn daemon-side,
      // but beginTurn already armed the clock: stop the spinner/stream and
      // idle the turn (#1509), mirroring handleError's full reset. Left
      // armed, queryStartTime > 0 makes Ctrl+C fire an abort for a turn
      // that never ran and lets a late broadcast result render a stats
      // footer (streamViewResult.ts guards on queryStartTime > 0).
      stopTurnStream();
      resetTurnState();
    },
    markSubmit() {
      if (state.debugMode && !state.firstQueryDone) {
        resetDebugTimers(state);
        state.debugSubmitTime = Date.now();
      }
    },
    resetDebugState() {
      state.firstQueryDone = false;
      resetDebugTimers(state);
    },
    get debugMode() {
      return state.debugMode;
    },
    set debugMode(v: boolean) {
      state.debugMode = v;
    },
    get isStreaming() {
      return state.isStreaming;
    },
    set isStreaming(v: boolean) {
      state.isStreaming = v;
    },
    get currentText() {
      return state.currentText;
    },
    set currentText(v: string) {
      state.currentText = v;
    },
    get toolCount() {
      return state.toolCount;
    },
    set toolCount(v: number) {
      state.toolCount = v;
    },
    get queryStartTime() {
      return state.queryStartTime;
    },
    set queryStartTime(v: number) {
      state.queryStartTime = v;
    },
  };
}

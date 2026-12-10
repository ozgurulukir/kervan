// IPC Integration for Kervan TUI
import { IpcClient } from "../client.js";
import { ONE_SHOT_TURN_TIMEOUT_MS } from "../cli/oneShot.js";
import type { UsagePayload } from "../protocol/results.js";
import {
  attachControlChannel,
  type ControlChannel,
} from "../controlChannel.js";
import { Action } from "./types.js";

/** Minimal ref shape the TUI app hands down as the streaming source of truth. */
export interface StreamingBufferRef {
  current: string;
}

export interface IpcEvent {
  type: string;
  [key: string]: unknown;
}

export interface IpcConfig {
  socketPath: string;
  cwd?: string;
  model?: string;
}

// Build the initialize params for a TUI connection. The daemon derives the
// shared session key from cwd + shared_session_id, so the control channel
// must clone these exactly to land in the same session.
export function buildTuiInitParams(config: IpcConfig): Record<string, unknown> {
  return {
    cwd: config.cwd || process.cwd(),
    model: config.model,
    settings: {},
    protocol_version: "1",
    shared_session_id: "tui",
  };
}

// Attach a dedicated control connection for mid-turn RPCs (permission
// responses). Degrades to the main client with timeouts disabled when the
// control socket cannot be established.
export async function attachTuiControlChannel(
  client: IpcClient,
  config: IpcConfig,
): Promise<ControlChannel> {
  return attachControlChannel({
    socketPath: config.socketPath,
    initParams: buildTuiInitParams(config),
    fallbackClient: client,
  });
}

// Create IPC client and connect
export async function createIpcConnection(
  config: IpcConfig,
): Promise<IpcClient> {
  const client = new IpcClient();
  await client.connect(config.socketPath);

  // Send initialize message to register as a client
  // This is required by the backend
  try {
    await client.request("initialize", buildTuiInitParams(config), 10000);
  } catch {
    // Continue without initialize — some backends may not require it.
    // Silent by design: the removed log printed success even when the
    // initialize request failed, which was false on this path.
  }

  return client;
}

// Subscribe to IPC events and dispatch actions
// The backend sends "stream/event" notifications with EngineEvent types
export function subscribeToEvents(
  client: IpcClient,
  dispatch: React.Dispatch<Action>,
  streamingContentRef?: StreamingBufferRef,
  thinkingContentRef?: StreamingBufferRef,
): () => void {
  const handlers: Array<() => void> = [];

  // ── Stream chunk batching ──────────────────────────────────────────
  // assistant/thinking chunks can arrive at token rate (dozens per second).
  // Dispatching each one triggers a full Ink re-render; instead we buffer
  // chunks and flush at most once per FLUSH_INTERVAL_MS. A trailing timer
  // guarantees the final buffered text is never lost.
  const FLUSH_INTERVAL_MS = 70;
  let streamBuf = "";
  let thinkingBuf = "";
  let flushTimer: ReturnType<typeof setTimeout> | null = null;

  const flushBuffers = () => {
    if (streamBuf) {
      // The App's result handler runs in this same notification tick, before
      // React can re-render and copy the dispatched state back into the ref.
      // Update the ref synchronously so the trailing chunk is never lost.
      if (streamingContentRef) streamingContentRef.current += streamBuf;
      dispatch({ type: "APPEND_STREAM", payload: streamBuf });
      streamBuf = "";
    }
    if (thinkingBuf) {
      if (thinkingContentRef) thinkingContentRef.current += thinkingBuf;
      dispatch({ type: "APPEND_THINKING", payload: thinkingBuf });
      thinkingBuf = "";
    }
    flushTimer = null;
  };

  const scheduleFlush = () => {
    if (flushTimer === null) {
      flushTimer = setTimeout(flushBuffers, FLUSH_INTERVAL_MS);
    }
  };

  // Flush immediately when the turn ends so no trailing text is stuck.
  const flushNow = () => {
    if (flushTimer !== null) {
      clearTimeout(flushTimer);
      flushTimer = null;
    }
    flushBuffers();
  };

  // Main stream/event handler - handles all EngineEvent types
  const unsubStreamEvent = client.onNotification("stream/event", (params) => {
    const p = params as { type: string; [key: string]: unknown };

    switch (p.type) {
      case "assistant_chunk": {
        // { type: "assistant_chunk", content: string, tool_use_id?: string }
        streamBuf += p.content as string;
        scheduleFlush();
        break;
      }

      case "thinking_chunk": {
        // { type: "thinking_chunk", content: string }
        thinkingBuf += p.content as string;
        scheduleFlush();
        break;
      }

      case "tool_use": {
        // { type: "tool_use", tool_name: string, input: object, tool_use_id: string }
        const toolName = (p.tool_name as string) || "tool";
        const toolId = (p.tool_use_id as string) || "";
        const input = p.input ?? {};
        dispatch({
          type: "ADD_TOOL_USE",
          payload: { toolName, toolId, input },
        });
        break;
      }

      case "tool_result": {
        // { type: "tool_result", tool_use_id: string, output: object, is_error: bool }
        const toolId = (p.tool_use_id as string) || "";
        const output =
          typeof p.output === "string"
            ? p.output
            : JSON.stringify(p.output, null, 2);
        const isError = p.is_error === true;
        dispatch({
          type: "ADD_TOOL_RESULT",
          payload: { toolId, output, isError },
        });
        break;
      }

      case "usage":
      case "result": {
        // { type: "result", status: string, usage: object }
        flushNow();
        dispatch({ type: "SET_STREAMING", payload: false });
        // Partial (#987): patch deltas may omit usage keys — the wire does
        // not guarantee all four fields (see protocol/results.ts).
        const usage = (p.usage || (p.type === "usage" ? p : undefined)) as
          Partial<UsagePayload> | undefined;
        if (usage && typeof usage === "object") {
          const promptTokens = Number(usage.input_tokens ?? 0);
          const completionTokens = Number(usage.output_tokens ?? 0);
          const totalTokens = Number(promptTokens + completionTokens);
          // `usage` carries token counts only; cost is its sibling
          // `total_cost_usd` on the result event, not part of `usage`.
          const cost = Number(
            (p as { total_cost_usd?: number }).total_cost_usd ?? 0,
          );
          dispatch({
            type: "UPDATE_USAGE",
            payload: {
              promptTokens,
              completionTokens,
              totalTokens,
              cost,
            },
          });
        }
        break;
      }

      case "permission_request": {
        // Hand the decision to the app: it either auto-allows (persisted
        // knob) or queues the request for the PermissionDialog. The response
        // itself rides the control channel — see App.tsx.
        const toolUseId = (p.tool_use_id as string) || "";
        if (!toolUseId) break;
        dispatch({
          type: "QUEUE_PERMISSION",
          payload: {
            toolUseId,
            toolName: (p.tool_name as string) || "tool",
            inputPreview: JSON.stringify(p.input ?? {}).slice(0, 400),
            askTimeoutSecs: (p.ask_timeout_secs as number) || undefined,
            targetPath: (p.target_path as string) || undefined,
          },
        });
        break;
      }

      case "error": {
        // { type: "error", message: string }
        flushNow();
        const errorParams = p as {
          message?: unknown;
          error?: { message?: unknown };
        };
        const message =
          errorParams.message || errorParams.error?.message || "Unknown error";
        dispatch({ type: "SET_ERROR", payload: String(message) });
        break;
      }
    }
  });
  handlers.push(unsubStreamEvent);

  // Error notification (direct)
  const unsubError = client.onNotification("error", (params) => {
    const p = params as { message?: unknown; error?: unknown };
    const errMsg =
      typeof p.message === "string"
        ? p.message
        : typeof p.error === "string"
          ? p.error
          : typeof p === "string"
            ? p
            : JSON.stringify(p);
    dispatch({ type: "SET_ERROR", payload: String(errMsg) });
  });
  handlers.push(unsubError);

  // Return unsubscribe all
  return () => {
    if (flushTimer !== null) {
      clearTimeout(flushTimer);
      flushTimer = null;
    }
    for (const unsub of handlers) {
      unsub();
    }
  };
}

// Send a message to the backend using submitMessage
export async function sendMessage(
  client: IpcClient,
  content: string,
): Promise<void> {
  await client.request(
    "submitMessage",
    {
      prompt: content, // string (daemon expects prompt.as_str())
      uuid: null,
      attachments: null,
    },
    ONE_SHOT_TURN_TIMEOUT_MS,
  );
}

/**
 * One-shot stream-event handling (#1547 split from oneShot.ts): turns a
 * daemon `stream/event` notification into the per-turn buffers and the
 * `--json` meta (turns/model_calls/tool_calls/denials) that executeOneShot
 * reports. Kept separate so oneShot.ts stays under the file-length cap.
 */
import type { ControlChannel } from "../controlChannel.js";
import { DIM, FG_RED, RESET } from "../colors.js";

export interface OneShotToolCall {
  name: string;
  exit_code: number | null;
  exitCode?: number | null;
  is_error?: boolean;
}

export interface OneShotJsonMeta {
  session_id?: string;
  resumed?: boolean;
  turns?: number;
  model_calls?: number;
  tool_calls?: OneShotToolCall[];
  denials?: number;
}

/** Single source for the --json failure document: stdout only, one shape. */
export function emitJsonFailure(
  error: { code?: string; message?: string } | string,
  response = "",
  toolsUsed: Array<{ name: string; input?: unknown }> = [],
  stdinTruncated = false,
  meta?: OneShotJsonMeta,
): void {
  const normalized =
    typeof error === "string" ? { message: error } : { ...error };
  console.log(
    JSON.stringify(
      {
        success: false,
        error: normalized,
        ...(response ? { partial_response: response } : {}),
        response,
        tools_used: toolsUsed,
        ...(stdinTruncated ? { stdin_truncated: true } : {}),
        ...(meta?.session_id ? { session_id: meta.session_id } : {}),
        ...(meta?.resumed !== undefined ? { resumed: meta.resumed } : {}),
        ...(meta?.turns !== undefined ? { turns: meta.turns } : {}),
        ...(meta?.model_calls !== undefined
          ? { model_calls: meta.model_calls }
          : {}),
        ...(meta?.tool_calls ? { tool_calls: meta.tool_calls } : {}),
        ...(meta?.denials !== undefined ? { denials: meta.denials } : {}),
      },
      null,
      2,
    ),
  );
}

function exitCodeFromToolResult(params: any): number | null {
  if (!params || typeof params !== "object") return null;
  if (params.is_error === true) return 1;
  const codeOf =
    typeof params.exit_code === "number"
      ? params.exit_code
      : typeof params.exitCode === "number"
        ? params.exitCode
        : typeof params.code === "number"
          ? params.code
          : null;
  if (codeOf !== null) return codeOf < 0 ? 1 : codeOf;
  const out = params.output ?? params.result ?? params.content;
  if (out && typeof out === "object") {
    if (out.is_error === true) return 1;
    if (typeof out.exit_code === "number")
      return out.exit_code < 0 ? 1 : out.exit_code;
    if (typeof out.exitCode === "number")
      return out.exitCode < 0 ? 1 : out.exitCode;
    if (typeof out.code === "number") return out.code < 0 ? 1 : out.code;
  }
  return params.is_error === false ? 0 : null;
}

export interface OneShotStreamState {
  fullResponse: string;
  turnBuffer: string;
  turnCount: number;
  turnsSeen: boolean;
  denials: number;
  toolCalls: OneShotToolCall[];
  toolCallIndex: Map<string, number>;
  toolsUsed: Array<{ name: string; input?: unknown }>;
  lastError: { code?: string; message?: string } | null;
}

export async function handleOneShotStreamEvent(
  state: OneShotStreamState,
  params: any,
  ctx: {
    jsonMode: boolean;
    autoApprovePermissions: boolean;
    control: ControlChannel;
    pushAssistantText: (text: string) => void;
  },
): Promise<void> {
  if (!params) return;
  if (params.type === "error") {
    state.lastError = { code: params.code, message: params.message };
    if (!ctx.jsonMode) {
      process.stderr.write(
        `${FG_RED}[error] ${params.code || "error"}: ${params.message || ""}${RESET}\n`,
      );
    }
    return;
  }
  if (params.type === "turn_start") {
    // Sub-agent turns (parent_turn_id set) must not inflate the
    // top-level turn/model-call counts (#1547 L-5).
    if (params.parent_turn_id === undefined || params.parent_turn_id === null) {
      state.turnsSeen = true;
      state.turnCount += 1;
    }
    // #1544: a new LLM turn starts fresh; earlier turns' text (tool
    // preambles, promise-nudge first attempts) must not leak into the
    // final answer. Clearing `fullResponse` too matters when this turn
    // ends with no `result` event: the settle below must report this
    // turn's (empty) text, not resurrect the previous turn's answer.
    state.turnBuffer = "";
    state.fullResponse = "";
  } else if (params.type === "assistant_chunk" && params.content) {
    // Current stream vocabulary (same as the interactive REPL).
    state.turnBuffer += params.content;
    ctx.pushAssistantText(params.content);
  } else if (params.type === "text_delta" && params.text) {
    // Legacy event shape kept for older daemons.
    state.turnBuffer += params.text;
    ctx.pushAssistantText(params.text);
  } else if (params.type === "result") {
    // #1544 duplicate guard: the terminal aggregated text replaces the
    // streamed buffer outright when it differs — never appended — so a
    // daemon that streams AND aggregates cannot double the answer, and
    // a non-streaming daemon's answer is still captured. An empty
    // aggregated `text` (e.g. a turn that ended on tools) keeps the
    // streamed buffer rather than wiping it.
    const resultText =
      typeof params.text === "string"
        ? params.text
        : typeof params.result?.text === "string"
          ? params.result.text
          : "";
    if (resultText !== "" && resultText !== state.turnBuffer) {
      state.turnBuffer = resultText;
    }
    state.fullResponse = state.turnBuffer;
  } else if (params.type === "tool_use" && params.tool_name) {
    state.toolsUsed.push({ name: params.tool_name, input: params.input });
    state.toolCalls.push({
      name: params.tool_name,
      exit_code: null,
      exitCode: null,
      is_error: false,
    });
    if (typeof params.tool_use_id === "string") {
      state.toolCallIndex.set(params.tool_use_id, state.toolCalls.length - 1);
    }
    if (!ctx.jsonMode && process.stderr.isTTY) {
      process.stderr.write(`${DIM}[tool: ${params.tool_name}]${RESET}\n`);
    }
  } else if (params.type === "tool_result") {
    const idx =
      typeof params.tool_use_id === "string"
        ? state.toolCallIndex.get(params.tool_use_id)
        : undefined;
    if (idx !== undefined) {
      const code = exitCodeFromToolResult(params);
      state.toolCalls[idx].exit_code = code;
      state.toolCalls[idx].exitCode = code;
      state.toolCalls[idx].is_error = code !== null && code !== 0;
    }
  } else if (params.type === "permission_request") {
    // Fail closed, matching the daemon's headless PermissionBridge: a
    // one-shot run has no operator watching, so every ask is denied unless
    // the caller explicitly opted in with -y/--yes. Explicit deny rules
    // stay authoritative daemon-side, before any prompt.
    if (!ctx.autoApprovePermissions) {
      state.denials += 1;
      const tool = String(params.tool_name ?? "unknown tool");
      process.stderr.write(
        `[deny] permission request for ${tool} denied (one-shot mode without --yes; pass -y/--yes to auto-approve)\n`,
      );
      try {
        await ctx.control.request("permissionResponse", {
          tool_use_id: params.tool_use_id,
          decision: "deny",
        });
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        process.stderr.write(
          `[warn] permissionResponse failed for ${String(params.tool_use_id ?? "")}: ${msg}\n`,
        );
      }
      return;
    }
    try {
      await ctx.control.request("permissionResponse", {
        tool_use_id: params.tool_use_id,
        decision: "allow",
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      process.stderr.write(
        `[warn] permissionResponse failed for ${String(params.tool_use_id ?? "")}: ${msg}\n`,
      );
    }
  }
}

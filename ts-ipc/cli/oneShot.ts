/**
 * One-shot (`kervan "<prompt>"`) plumbing: piped-stdin collection with
 * idle/first-chunk deadlines, the `--json` failure document helper, and the
 * executeOneShot turn driver (fail-closed permission asks, finite timeouts,
 * stdout drain before exit). Source-pinned by cliOneShot/cli-contract
 * regression tests.
 */

import { IpcClient } from "../client.js";
import type { ControlChannel } from "../controlChannel.js";
import { sanitizeTerminalText } from "../sanitize.js";
import { createSmartuiStreamFilter } from "../gateway/formatters/smartuiStream.js";
import { DIM, FG_RED, RESET } from "../colors.js";

/** Idle cutoff for piped stdin, reset on every chunk after the first. */
const STDIN_IDLE_TIMEOUT_MS = 1500;
/** Deadline for the FIRST byte: a silent producer must not hang the CLI. */
const STDIN_FIRST_CHUNK_TIMEOUT_MS = 10_000;

export interface StdinRead {
  text: string;
  /** True when a deadline/error ended the read before the stream's `end`. */
  truncated: boolean;
}

export async function readAllStdin(): Promise<StdinRead> {
  if (process.stdin.isTTY) {
    return { text: "", truncated: false };
  }
  return new Promise((resolve) => {
    let data = "";
    let timer: NodeJS.Timeout | null = null;
    let settled = false;
    function onData(chunk: string): void {
      data += chunk;
      armTimer(STDIN_IDLE_TIMEOUT_MS, "idle");
    }
    function onEnd(): void {
      finish({ text: data.trim(), truncated: false });
    }
    function onError(err: Error): void {
      process.stderr.write(`[warn] stdin read error: ${err?.message || err}\n`);
      finish({ text: data.trim(), truncated: true });
    }
    // Post-settle swallow: detaching every listener would leave a late
    // stdin `error` (e.g. EPIPE once the producer dies during the turn)
    // unhandled and crash the process mid-turn. A paused stream performs
    // no reads, so this is belt-and-braces — but `destroy(err)` can still
    // emit it, and the turn must not pay for a stream it already abandoned.
    function swallowLateError(err: Error): void {
      process.stderr.write(
        `[warn] stdin error after read settled, ignoring: ${err?.message || err}\n`,
      );
    }
    const finish = (value: StdinRead) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      // Detach before resolving (#1498): the resumed stream would otherwise
      // keep the event loop alive past the turn — `executeOneShot` only sets
      // `process.exitCode`, so a silent producer (`tail -f /dev/null`) hangs
      // the CLI even though the result is already decided. Pause+unref cover
      // the deadline/error exits; on `end` the stream is already spent.
      process.stdin.off("data", onData);
      process.stdin.off("end", onEnd);
      process.stdin.off("error", onError);
      if (value.truncated) {
        process.stdin.pause();
        process.stdin.unref?.();
        // Keep exactly one swallow so a late post-settle `error` cannot
        // crash the turn (see swallowLateError); data/end stay detached.
        process.stdin.on("error", swallowLateError);
      }
      resolve(value);
    };
    const armTimer = (ms: number, reason: string) => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        // Deadline hit before `end`: the tail of the stream is never read.
        const detail =
          reason === "first-chunk"
            ? `stdin produced no data within ${ms}ms — continuing without piped input`
            : `stdin idle for ${ms}ms — continuing with the ${data.length} chars received so far; the tail was discarded (kill any slow producer or increase its throughput)`;
        process.stderr.write(`[warn] ${detail}\n`);
        finish({ text: data.trim(), truncated: true });
      }, ms);
    };

    process.stdin.setEncoding("utf-8");
    process.stdin.on("data", onData);
    process.stdin.on("end", onEnd);
    process.stdin.on("error", onError);
    // Arm immediately: a producer that never emits its first byte cannot hang
    // forever. Once data flows this is replaced by the shorter idle timer.
    armTimer(STDIN_FIRST_CHUNK_TIMEOUT_MS, "first-chunk");
    process.stdin.resume();
  });
}

/** Generous but finite ceiling for one-shot turns: a silent daemon fails CI
 * instead of hanging it, while long legitimate agent runs still finish. */
export const ONE_SHOT_INIT_TIMEOUT_MS = 60_000;
/** Ceiling for ANY interactive turn — one-shot, typed REPL and `/voice`
 * (`cli/voiceCommand.ts:submitVoiceTurn`) — not only one-shot runs. The name
 * predates the other submit sites; renaming it would ripple through the CLI
 * without changing behaviour, so read it as "the turn ceiling". Every
 * interactive submit site must pass it explicitly: `IpcClient.request` falls
 * back to a 30 s default, which a real turn outlives. */
export const ONE_SHOT_TURN_TIMEOUT_MS = 30 * 60_000;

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
  const direct =
    typeof params.exit_code === "number"
      ? params.exit_code
      : typeof params.exitCode === "number"
        ? params.exitCode
        : typeof params.code === "number"
          ? params.code
          : null;
  if (direct !== null) return direct;
  if (params.is_error === true) return 1;
  const out = params.output ?? params.result ?? params.content;
  if (out && typeof out === "object") {
    if (typeof out.exit_code === "number") return out.exit_code;
    if (typeof out.exitCode === "number") return out.exitCode;
    if (typeof out.code === "number") return out.code;
    if (out.is_error === true) return 1;
  }
  return params.is_error === false ? 0 : null;
}

export async function executeOneShot(
  client: IpcClient,
  initParams: Record<string, unknown>,
  control: ControlChannel,
  prompt: string,
  jsonMode: boolean,
  autoApprovePermissions: boolean,
  stdinTruncated: boolean,
): Promise<void> {
  await client.request("initialize", initParams, ONE_SHOT_INIT_TIMEOUT_MS);

  // #1544: `fullResponse` carried both the streamed chunks AND the final
  // aggregated `result.text` of the same turn, doubling the answer
  // (`"1304713047"`), and accumulated across every turn of a multi-turn
  // query (tool preamble + final answer). Per-turn buffer + replace-on-
  // result: the streamed buffer resets at each `turn_start`, and the
  // terminal `result.text` REPLACES it when they differ outright, so the
  // reported `response` is always the LAST turn's text exactly once, no
  // matter whether the daemon streamed it, aggregated it, or both.
  let fullResponse = "";
  let turnBuffer = "";
  // #1547 --json meta (turns/model_calls/tool_calls/denials) from stream
  // events; legacy daemons without turn_start settle to one implicit turn.
  let turnCount = 0;
  let turnsSeen = false;
  let denials = 0;
  const toolCalls: OneShotToolCall[] = [];
  const toolCallIndex = new Map<string, number>();
  const toolsUsed: Array<{ name: string; input?: unknown }> = [];
  // Terminal failure carried by the daemon's `error` event — the submitMessage
  // RPC resolves even on failed turns, so success is decided HERE too.
  let lastError: { code?: string; message?: string } | null = null;
  // #552 wants chunks on stdout as they arrive; #889 wants raw smartui JSON
  // never on stdout. The stream filter keeps both: prose flows immediately, a
  // fence is held until it closes, then written as one converted unit. Built
  // eagerly (a no-op until the first push) rather than lazily inside the
  // callback: a `let` written only inside a closure stays narrowed to its
  // initializer for readers outside it, so the `?.flush()` below would see
  // `never` under tsc.
  const smartuiFilter: ReturnType<typeof createSmartuiStreamFilter> | null =
    jsonMode
      ? null
      : createSmartuiStreamFilter((out) =>
          process.stdout.write(sanitizeTerminalText(out)),
        );
  const pushAssistantText = (text: string) => {
    smartuiFilter?.push(text);
  };

  client.onNotification("stream/event", async (params: any) => {
    if (!params) return;
    if (params.type === "error") {
      lastError = { code: params.code, message: params.message };
      if (!jsonMode) {
        process.stderr.write(
          `${FG_RED}[error] ${params.code || "error"}: ${params.message || ""}${RESET}\n`,
        );
      }
      return;
    }
    if (params.type === "turn_start") {
      turnsSeen = true;
      turnCount += 1;
      // #1544: a new LLM turn starts fresh; earlier turns' text (tool
      // preambles, promise-nudge first attempts) must not leak into the
      // final answer. Clearing `fullResponse` too matters when this turn
      // ends with no `result` event: the settle below must report this
      // turn's (empty) text, not resurrect the previous turn's answer.
      turnBuffer = "";
      fullResponse = "";
    } else if (params.type === "assistant_chunk" && params.content) {
      // Current stream vocabulary (same as the interactive REPL).
      turnBuffer += params.content;
      pushAssistantText(params.content);
    } else if (params.type === "text_delta" && params.text) {
      // Legacy event shape kept for older daemons.
      turnBuffer += params.text;
      pushAssistantText(params.text);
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
      if (resultText !== "" && resultText !== turnBuffer) {
        turnBuffer = resultText;
      }
      fullResponse = turnBuffer;
    } else if (params.type === "tool_use" && params.tool_name) {
      toolsUsed.push({ name: params.tool_name, input: params.input });
      toolCalls.push({
        name: params.tool_name,
        exit_code: null,
        exitCode: null,
        is_error: false,
      });
      if (typeof params.tool_use_id === "string") {
        toolCallIndex.set(params.tool_use_id, toolCalls.length - 1);
      }
      if (!jsonMode && process.stderr.isTTY) {
        process.stderr.write(`${DIM}[tool: ${params.tool_name}]${RESET}\n`);
      }
    } else if (params.type === "tool_result") {
      const idx =
        typeof params.tool_use_id === "string"
          ? toolCallIndex.get(params.tool_use_id)
          : undefined;
      if (idx !== undefined) {
        const code = exitCodeFromToolResult(params);
        toolCalls[idx].exit_code = code;
        toolCalls[idx].exitCode = code;
        toolCalls[idx].is_error = code !== null && code !== 0;
      }
    } else if (params.type === "permission_request") {
      // Fail closed, matching the daemon's headless PermissionBridge: a
      // one-shot run has no operator watching, so every ask is denied unless
      // the caller explicitly opted in with -y/--yes. Explicit deny rules
      // stay authoritative daemon-side, before any prompt.
      if (!autoApprovePermissions) {
        denials += 1;
        const tool = String(params.tool_name ?? "unknown tool");
        process.stderr.write(
          `[deny] permission request for ${tool} denied (one-shot mode without --yes; pass -y/--yes to auto-approve)\n`,
        );
        try {
          await control.request("permissionResponse", {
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
        await control.request("permissionResponse", {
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
  });

  try {
    const result = await client.request(
      "submitMessage",
      { prompt },
      ONE_SHOT_TURN_TIMEOUT_MS,
    );

    // Notifications dispatch per-method behind the pending tail (#1511): an
    // error event can still be chained behind a permission_request handler
    // awaiting the control channel when submitMessage resolves. Flush the
    // queue before reading lastError, or that failed turn reports success.
    await client.flushNotifications("stream/event");

    // #1544: `fullResponse` is only assigned by the terminal `result`
    // handler above. Legacy/non-streaming daemons that never send a
    // `result` event leave it empty while `turnBuffer` holds the streamed
    // answer — settle from the buffer so the JSON document still carries
    // the answer exactly once.
    if (!fullResponse) {
      // No `result` event arrived (legacy daemon): settle from the buffer.
      // After a `turn_start` the buffer holds only the current turn, so an
      // empty buffer here correctly reports "" instead of an earlier turn.
      fullResponse = turnBuffer;
    } else if (!turnBuffer) {
      // A `result` event with empty text cleared the buffer into
      // fullResponse; keep the (empty) final turn authoritative: nothing
      // streamed and nothing aggregated this turn means "" — do not fall
      // back to any earlier text.
      fullResponse = "";
    }
    // One-shot session id for the JSON callers (#1544): surface the
    // `shared_session_id` this run actually used (initParams echoes it)
    // so a script can resume/log it. Absent for legacy callers that
    // never sent one.
    const sharedSessionId =
      typeof initParams.shared_session_id === "string"
        ? initParams.shared_session_id
        : undefined;
    // #1547: `session_id` mirrors `shared_session_id`; `resumed` is true only
    // when --resume/--session named the session (fresh/`--new-session` = false).
    const sharedSessionIdExplicit = initParams.shared_session_explicit === true;
    const resumed = sharedSessionIdExplicit;
    const finalTurns = turnsSeen ? turnCount : 1;
    const meta: OneShotJsonMeta = {
      ...(sharedSessionId ? { session_id: sharedSessionId } : {}),
      resumed,
      turns: finalTurns,
      model_calls: finalTurns,
      tool_calls: toolCalls,
      denials,
    };

    // Any terminal error event means the turn failed — even if it streamed
    // partial text first (provider 5xx after "Let me look at…"). A CI wrapper
    // keying on exit code / success must never see a failed fix as success.
    const failed = Boolean(lastError);
    if (jsonMode) {
      if (failed) {
        emitJsonFailure(
          lastError ?? { message: "Turn failed" },
          fullResponse,
          toolsUsed,
          stdinTruncated,
          meta,
        );
      } else {
        console.log(
          JSON.stringify(
            {
              success: true,
              response: fullResponse,
              tools_used: toolsUsed,
              raw_result: result,
              ...(sharedSessionId
                ? { shared_session_id: sharedSessionId }
                : {}),
              ...(meta.session_id ? { session_id: meta.session_id } : {}),
              resumed,
              turns: finalTurns,
              model_calls: finalTurns,
              tool_calls: toolCalls,
              denials,
              ...(stdinTruncated ? { stdin_truncated: true } : {}),
            },
            null,
            2,
          ),
        );
      }
    } else {
      // Degrade then sanitize (#889): whatever the filter held
      // back (an open fence) converts now — the fallback note, never raw JSON.
      smartuiFilter?.flush();
      if (!fullResponse.endsWith("\n")) {
        process.stdout.write("\n");
      }
    }
    await control.close().catch(() => {});
    await client.disconnect().catch(() => {});
    // Let stdout drain before the process ends: `process.exit` here can
    // truncate a piped JSON document.
    process.exitCode = failed ? 1 : 0;
    return;
  } catch (err: any) {
    if (jsonMode) {
      // The submitMessage RPC itself failed: no terminal `result` may have
      // run, so `fullResponse` can still be empty while the current turn's
      // streamed text sits in `turnBuffer`. Report what was actually
      // streamed this turn (kept "turnBuffer || fullResponse" for
      // back-compat with a completed result before the throw).
      emitJsonFailure(
        err?.message || String(err),
        turnBuffer || fullResponse,
        toolsUsed,
        stdinTruncated,
        {
          ...(typeof initParams.shared_session_id === "string"
            ? { session_id: initParams.shared_session_id }
            : {}),
          resumed: initParams.shared_session_explicit === true,
          turns: turnsSeen ? turnCount : 1,
          model_calls: turnsSeen ? turnCount : 1,
          tool_calls: toolCalls,
          denials,
        },
      );
    } else {
      console.error(`${FG_RED}Error:${RESET} ${err?.message || err}`);
    }
    await control.close().catch(() => {});
    await client.disconnect().catch(() => {});
    process.exitCode = 1;
    return;
  }
}

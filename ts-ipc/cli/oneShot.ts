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
import { FG_RED, RESET } from "../colors.js";
import {
  emitJsonFailure,
  handleOneShotStreamEvent,
  type OneShotJsonMeta,
  type OneShotStreamState,
  type OneShotToolCall,
} from "./oneShotStream.js";

export { emitJsonFailure };
export type { OneShotJsonMeta, OneShotStreamState, OneShotToolCall };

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

export async function executeOneShot(
  client: IpcClient,
  initParams: Record<string, unknown>,
  control: ControlChannel,
  prompt: string,
  jsonMode: boolean,
  autoApprovePermissions: boolean,
  stdinTruncated: boolean,
  // #1547: whether --resume/--session named the session. Client-local
  // knowledge (never sent on the initialize wire) used only as the
  // fallback when the daemon did not report its own `resumed` history
  // flag — the daemon value always wins.
  sessionExplicit: boolean = false,
): Promise<void> {
  const sharedSessionId =
    typeof initParams.shared_session_id === "string"
      ? initParams.shared_session_id
      : undefined;
  const streamState: OneShotStreamState = {
    fullResponse: "",
    turnBuffer: "",
    turnCount: 0,
    turnsSeen: false,
    denials: 0,
    toolCalls: [],
    toolCallIndex: new Map(),
    toolsUsed: [],
    lastError: null,
  };
  const buildMeta = (resumed: boolean): OneShotJsonMeta => ({
    ...(sharedSessionId ? { session_id: sharedSessionId } : {}),
    resumed,
    turns: streamState.turnsSeen ? streamState.turnCount : 1,
    model_calls: streamState.turnsSeen ? streamState.turnCount : 1,
    tool_calls: streamState.toolCalls,
    denials: streamState.denials,
  });
  let initResult: any = null;
  try {
    initResult = await client.request(
      "initialize",
      initParams,
      ONE_SHOT_INIT_TIMEOUT_MS,
    );
  } catch (err: any) {
    if (jsonMode) {
      emitJsonFailure(
        err?.message || String(err),
        "",
        streamState.toolsUsed,
        stdinTruncated,
        {
          ...buildMeta(false),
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

  // #1544: `fullResponse` carried both the streamed chunks AND the final
  // aggregated `result.text` of the same turn, doubling the answer
  // (`"1304713047"`), and accumulated across every turn of a multi-turn
  // query (tool preamble + final answer). Per-turn buffer + replace-on-
  // result: the streamed buffer resets at each `turn_start`, and the
  // terminal `result.text` REPLACES it when they differ outright, so the
  // reported `response` is always the LAST turn's text exactly once, no
  // matter whether the daemon streamed it, aggregated it, or both.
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
    await handleOneShotStreamEvent(streamState, params, {
      jsonMode,
      autoApprovePermissions,
      control,
      pushAssistantText,
    });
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
    if (!streamState.fullResponse) {
      // No `result` event arrived (legacy daemon): settle from the buffer.
      // After a `turn_start` the buffer holds only the current turn, so an
      // empty buffer here correctly reports "" instead of an earlier turn.
      streamState.fullResponse = streamState.turnBuffer;
    } else if (!streamState.turnBuffer) {
      // A `result` event with empty text cleared the buffer into
      // fullResponse; keep the (empty) final turn authoritative: nothing
      // streamed and nothing aggregated this turn means "" — do not fall
      // back to any earlier text.
      streamState.fullResponse = "";
    }
    // One-shot session id for the JSON callers (#1544): surface the
    // `shared_session_id` this run actually used (initParams echoes it)
    // so a script can resume/log it. Absent for legacy callers that
    // never sent one.
    // #1547: prefer the daemon-reported history flag; fall back to the
    // client intent only when the daemon did not report one, and never
    // call an empty (message_count 0) explicit resume a resume.
    const resumed =
      typeof initResult?.resumed === "boolean"
        ? initResult.resumed
        : sessionExplicit &&
          !(
            typeof initResult?.message_count === "number" &&
            initResult.message_count === 0
          );
    const finalTurns = streamState.turnsSeen ? streamState.turnCount : 1;
    const meta = buildMeta(resumed);

    // Any terminal error event means the turn failed — even if it streamed
    // partial text first (provider 5xx after "Let me look at…"). A CI wrapper
    // keying on exit code / success must never see a failed fix as success.
    const failed = Boolean(streamState.lastError);
    if (jsonMode) {
      if (failed) {
        emitJsonFailure(
          streamState.lastError ?? { message: "Turn failed" },
          streamState.fullResponse,
          streamState.toolsUsed,
          stdinTruncated,
          meta,
        );
      } else {
        console.log(
          JSON.stringify(
            {
              success: true,
              response: streamState.fullResponse,
              tools_used: streamState.toolsUsed,
              raw_result: result,
              ...(sharedSessionId
                ? { shared_session_id: sharedSessionId }
                : {}),
              ...(meta.session_id ? { session_id: meta.session_id } : {}),
              resumed,
              turns: finalTurns,
              model_calls: finalTurns,
              tool_calls: streamState.toolCalls,
              denials: streamState.denials,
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
      if (!streamState.fullResponse.endsWith("\n")) {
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
        streamState.turnBuffer || streamState.fullResponse,
        streamState.toolsUsed,
        stdinTruncated,
        buildMeta(
          typeof initResult?.resumed === "boolean"
            ? initResult.resumed
            : sessionExplicit &&
                !(
                  typeof initResult?.message_count === "number" &&
                  initResult.message_count === 0
                ),
        ),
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

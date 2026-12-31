/**
 * #1544: one-shot (`kervan -p --json`) duplicate response + silent session
 * resume.
 *
 * Two defects, both pinned here:
 * 1. DUPLICATE: `executeOneShot` concatenated every `assistant_chunk` into
 *    `fullResponse`. A daemon streaming deltas AND a final aggregated
 *    `result.text` (or a multi-turn query whose tool preamble precedes the
 *    final answer) doubled the reported response ("1304713047"). The fix:
 *    a per-turn buffer reset at `turn_start`, replaced outright by a
 *    divergent terminal `result.text`, settled from the buffer when no
 *    `result` event ever arrives.
 * 2. SESSION: one-shot runs used `shared_session_id: "default"`, so every
 *    `-p` run in the same cwd silently resumed the previous session. The
 *    fix: a fresh per-run `oneshot-<uuid>` by default, `--resume`/
 *    `--session` to opt back in, `--new-session` explicit — the id is
 *    printed to stderr and echoed in the `--json` document.
 *
 * Hermetic: the real `executeOneShot` (imported, not source-extracted)
 * drives a fake client/control; `cli.ts` itself runs `main()` at import
 * time, so its session-flag wiring is pinned by source assertions over the
 * concatenated CLI sources (mirrors cliOneShot.test.ts). No daemon, socket,
 * home directory, or store is touched.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { executeOneShot } from "./oneShot.js";
import type { IpcClient } from "../client.js";
import type { ControlChannel } from "../controlChannel.js";

const cliRoot = fs.existsSync(path.resolve("ts-ipc/cli.ts"))
  ? path.resolve("ts-ipc")
  : path.resolve(".");

function readCliSource(): string {
  return ["cli.ts", "cli/oneShot.ts", "cli/helpText.ts"]
    .map((rel) => fs.readFileSync(path.join(cliRoot, rel), "utf-8"))
    .join("\n");
}

/** Drive executeOneShot in --json mode with a scripted event sequence. */
async function runJsonTurn(
  events: unknown[],
  initParams: Record<string, unknown> = {},
  opts: { throwAfterEvents?: boolean } = {},
): Promise<{ doc: any; exitCode: number }> {
  const logs: string[] = [];
  const origLog = console.log;
  const origExit = process.exitCode;
  console.log = (...args: unknown[]) => logs.push(args.map(String).join(" "));
  const drain = Promise.resolve();
  const fakeClient = {
    async request(method: string) {
      if (method === "submitMessage") {
        for (const e of events) handler?.(e);
        await drain;
        if (opts.throwAfterEvents) throw new Error("RPC submit failed");
      }
      return {};
    },
    onNotification(_method: string, h: (p: unknown) => unknown) {
      handler = h;
      return () => {};
    },
    async flushNotifications() {},
    async disconnect() {},
  };
  let handler: ((p: unknown) => unknown) | null = null;
  const fakeControl = {
    async request() {},
    async close() {},
  };
  try {
    await executeOneShot(
      fakeClient as unknown as IpcClient,
      initParams,
      fakeControl as unknown as ControlChannel,
      "prompt",
      true,
      false,
      false,
    );
    return {
      doc: JSON.parse(logs[logs.length - 1]),
      exitCode: process.exitCode as number,
    };
  } finally {
    console.log = origLog;
    process.exitCode = origExit;
  }
}

describe("one-shot duplicate response (#1544)", () => {
  test("streamed chunk + final aggregated result is not doubled", async () => {
    const { doc, exitCode } = await runJsonTurn([
      {
        type: "turn_start",
        turn_id: 1,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "assistant_chunk", content: "13047" },
      { type: "result", status: "complete", text: "13047" },
    ]);
    assert.equal(exitCode, 0);
    assert.equal(doc.success, true);
    assert.equal(doc.response, "13047", "answer must appear exactly once");
  });

  test("multi-turn query reports only the final turn's text", async () => {
    const { doc } = await runJsonTurn([
      {
        type: "turn_start",
        turn_id: 1,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "assistant_chunk", content: "Let me look at that file." },
      { type: "tool_use", tool_name: "Shell", tool_use_id: "t1" },
      {
        type: "turn_start",
        turn_id: 2,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "assistant_chunk", content: "The answer is " },
      { type: "assistant_chunk", content: "42" },
      { type: "result", status: "complete", text: "The answer is 42" },
    ]);
    assert.equal(doc.response, "The answer is 42");
    assert.deepEqual(doc.tools_used, [{ name: "Shell" }]);
  });

  test("a divergent final result replaces a stale streamed buffer", async () => {
    const { doc } = await runJsonTurn([
      {
        type: "turn_start",
        turn_id: 1,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "assistant_chunk", content: "first attempt" },
      {
        type: "turn_start",
        turn_id: 2,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "assistant_chunk", content: "stale draft" },
      { type: "result", status: "complete", text: "final answer" },
    ]);
    assert.equal(doc.response, "final answer");
  });

  test("no result event (legacy daemon) settles from the streamed buffer", async () => {
    const { doc } = await runJsonTurn([
      { type: "text_delta", text: "legacy " },
      { type: "text_delta", text: "answer" },
    ]);
    assert.equal(doc.success, true);
    assert.equal(doc.response, "legacy answer");
  });

  test("an empty streamed buffer with only a result still reports it once", async () => {
    const { doc } = await runJsonTurn([
      { type: "result", status: "complete", text: "aggregated only" },
    ]);
    assert.equal(doc.response, "aggregated only");
  });

  test("a later empty final turn does not resurrect the previous turn's answer", async () => {
    const { doc } = await runJsonTurn([
      {
        type: "turn_start",
        turn_id: 1,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "assistant_chunk", content: "A" },
      { type: "result", status: "complete", text: "A" },
      {
        type: "turn_start",
        turn_id: 2,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "tool_use", tool_name: "Shell", tool_use_id: "t2" },
      { type: "result", status: "complete", text: "" },
    ]);
    assert.equal(doc.response, "");
  });

  test("a later textless turn with no result event reports empty, not the prior answer", async () => {
    const { doc } = await runJsonTurn([
      {
        type: "turn_start",
        turn_id: 1,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "assistant_chunk", content: "A" },
      { type: "result", status: "complete", text: "A" },
      {
        type: "turn_start",
        turn_id: 2,
        parent_turn_id: null,
        agent_label: null,
      },
      { type: "tool_use", tool_name: "Shell", tool_use_id: "t2" },
    ]);
    assert.equal(doc.response, "");
  });

  test("rpc error partial_response keeps already-streamed text", async () => {
    const { doc, exitCode } = await runJsonTurn(
      [
        {
          type: "turn_start",
          turn_id: 1,
          parent_turn_id: null,
          agent_label: null,
        },
        { type: "assistant_chunk", content: "partial " },
        { type: "assistant_chunk", content: "answer" },
      ],
      {},
      { throwAfterEvents: true },
    );
    assert.equal(exitCode, 1);
    assert.equal(doc.success, false);
    assert.equal(doc.partial_response, "partial answer");
    assert.equal(doc.response, "partial answer");
  });

  test("the json document echoes the shared_session_id used", async () => {
    const { doc } = await runJsonTurn(
      [{ type: "assistant_chunk", content: "x" }],
      { shared_session_id: "oneshot-abc-123" },
    );
    assert.equal(doc.shared_session_id, "oneshot-abc-123");
  });
});

describe("one-shot session selection (#1544)", () => {
  const code = readCliSource();

  test("one-shot runs get a fresh per-run session id by default", () => {
    assert.match(code, /requestedSession \?\? `oneshot-\$\{randomUUID\(\)\}`/);
    assert.match(code, /isOneShot[\s\S]*?\? \(requestedSession/);
  });

  test("interactive runs keep the default session", () => {
    assert.match(code, /requestedSession \?\? "default"/);
  });

  test("a valueless --resume/--session fails instead of silently starting fresh", () => {
    assert.match(code, /requires a session id/);
    assert.match(code, /sessionFlagMissingValue/);
  });

  test("help states resume precedence and interactive honouring", () => {
    assert.match(code, /--resume wins over --session and --new-session/);
    assert.match(code, /Interactive: .*--resume\/--session are honoured/);
  });

  test("--resume/--session/--new-session flags are parsed", () => {
    assert.match(code, /arg === "--resume" \|\| arg === "--session"/);
    assert.match(code, /arg === "--new-session"/);
    assert.match(code, /arg\.startsWith\("--resume="\)/);
    assert.match(code, /arg\.startsWith\("--session="\)/);
  });

  test("an invalid requested session id fails before dialing", () => {
    assert.match(code, /SESSION_ID_RE = \/\^\[A-Za-z0-9_-\]\{1,128\}\$\//);
    assert.match(code, /is invalid: use only letters, digits/);
    assert.match(code, /emitPreDialJsonFailure\(msg/);
  });

  test("the session id used is printed to stderr", () => {
    assert.match(
      code,
      /process\.stderr\.write\(\s*`\[session\] one-shot using session/,
    );
  });

  test("help documents the session flags", () => {
    assert.match(code, /--resume <id>/);
    assert.match(code, /--new-session/);
  });

  test("--json resumed uses daemon value with explicit-intent fallback (#1547)", () => {
    // Client-local wiring: the explicit flag travels as a separate
    // executeOneShot argument, never on the initialize wire (#1547 M-1).
    assert.match(
      code,
      /await executeOneShot\([\s\S]*?requestedSession !== undefined/,
    );
    assert.doesNotMatch(code, /shared_session_explicit/);
  });

  test("--new-session alone leaves the explicit flag false", () => {
    // `--new-session` is a no-op in the parser; only --resume/--session
    // set requestedSession, so a fresh/`--new-session` run reports
    // resumed:false through the daemon's own flag (M-3).
    assert.match(code, /arg === "--new-session"/);
    assert.doesNotMatch(code, /newSession/);
  });
});

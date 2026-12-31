/**
 * #1547: `--json` one-shot output must be machine-checkable — a caller must
 * be able to tell "answered from tools" from "answered from history" without
 * parsing the prose. The document therefore always carries `session_id`,
 * `resumed`, `turns`, `model_calls`, `tool_calls[{name, exit_code}]` and
 * `denials` (on success and on failure), alongside the legacy fields
 * (`success`, `response`, `tools_used`, `raw_result`, `shared_session_id`).
 *
 * Hermetic: the real `executeOneShot` drives a fake client/control; no
 * daemon, socket, home directory, or store is touched.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { executeOneShot } from "./oneShot.js";
import type { IpcClient } from "../client.js";
import type { ControlChannel } from "../controlChannel.js";

async function runJsonTurn(
  events: unknown[],
  initParams: Record<string, unknown> = {},
  opts: {
    autoApprove?: boolean;
    throwAfterEvents?: boolean;
    sessionExplicit?: boolean;
    initResult?: unknown;
    throwOnInitialize?: boolean;
  } = {},
): Promise<{ doc: any; exitCode: number; decisions: string[] }> {
  const logs: string[] = [];
  const decisions: string[] = [];
  const origLog = console.log;
  const origExit = process.exitCode;
  console.log = (...args: unknown[]) => logs.push(args.map(String).join(" "));
  let handler: ((p: unknown) => unknown) | null = null;
  const fakeClient = {
    async request(method: string) {
      if (method === "initialize") {
        if (opts.throwOnInitialize) throw new Error("initialize failed");
        return opts.initResult ?? {};
      }
      if (method === "submitMessage") {
        for (const e of events) await handler?.(e);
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
  const fakeControl = {
    async request(_m: string, p: any) {
      decisions.push(String(p?.decision ?? ""));
    },
    async close() {},
  };
  try {
    await executeOneShot(
      fakeClient as unknown as IpcClient,
      initParams,
      fakeControl as unknown as ControlChannel,
      "prompt",
      true,
      opts.autoApprove ?? false,
      false,
      opts.sessionExplicit ?? false,
    );
    return {
      doc: JSON.parse(logs[logs.length - 1]),
      exitCode: process.exitCode as number,
      decisions,
    };
  } finally {
    console.log = origLog;
    process.exitCode = origExit;
  }
}

describe("one-shot --json meta (#1547)", () => {
  test("fresh run: session_id mirrors shared_session_id, resumed false, legacy fields kept", async () => {
    const { doc } = await runJsonTurn(
      [
        { type: "turn_start", turn_id: 1 },
        { type: "assistant_chunk", content: "42" },
        { type: "result", status: "complete", text: "42" },
      ],
      { shared_session_id: "oneshot-abc-123" },
    );
    assert.equal(doc.success, true);
    assert.equal(doc.response, "42");
    assert.equal(doc.session_id, "oneshot-abc-123");
    assert.equal(doc.shared_session_id, "oneshot-abc-123");
    assert.equal(doc.resumed, false);
    assert.equal(doc.turns, 1);
    assert.equal(doc.model_calls, 1);
    assert.deepEqual(doc.tool_calls, []);
    assert.deepEqual(doc.tools_used, []);
    assert.equal(doc.denials, 0);
    assert.ok("raw_result" in doc);
  });

  test("explicit --resume/--session run reports resumed true (legacy daemon fallback)", async () => {
    const { doc } = await runJsonTurn(
      [{ type: "assistant_chunk", content: "from history" }],
      { shared_session_id: "my-session" },
      { sessionExplicit: true },
    );
    assert.equal(doc.session_id, "my-session");
    // Legacy daemon: no initialize.resumed field, so the explicit
    // intent is the fallback; daemon now always reports it (#1547 M-3).
    assert.equal(doc.resumed, true);
    assert.equal(doc.turns, 1);
    assert.equal(doc.model_calls, 1);
  });

  test("turns and model_calls count turn_start events across a multi-turn query", async () => {
    const { doc } = await runJsonTurn(
      [
        { type: "turn_start", turn_id: 1 },
        { type: "assistant_chunk", content: "Let me look." },
        { type: "tool_use", tool_name: "Read", tool_use_id: "t1" },
        {
          type: "tool_result",
          tool_use_id: "t1",
          output: "file",
          is_error: false,
        },
        { type: "turn_start", turn_id: 2 },
        { type: "assistant_chunk", content: "done" },
        { type: "result", status: "complete", text: "done" },
      ],
      { shared_session_id: "oneshot-x" },
    );
    assert.equal(doc.turns, 2);
    assert.equal(doc.model_calls, 2);
    assert.equal(doc.tool_calls[0].name, "Read");
    assert.equal(doc.tool_calls[0].exit_code, 0);
    assert.deepEqual(doc.tools_used, [{ name: "Read" }]);
  });

  test("tool_calls carry exit_code from tool_result (success, error, explicit code)", async () => {
    const { doc } = await runJsonTurn(
      [
        { type: "tool_use", tool_name: "Bash", tool_use_id: "a" },
        {
          type: "tool_result",
          tool_use_id: "a",
          output: "ok",
          is_error: false,
        },
        { type: "tool_use", tool_name: "Bash", tool_use_id: "b" },
        {
          type: "tool_result",
          tool_use_id: "b",
          output: "boom",
          is_error: true,
        },
        { type: "tool_use", tool_name: "Bash", tool_use_id: "c" },
        {
          type: "tool_result",
          tool_use_id: "c",
          output: { exit_code: 3 },
          is_error: false,
        },
        { type: "tool_use", tool_name: "Bash", tool_use_id: "e" },
        {
          // Real Bash signal shape: child killed by a signal carries the
          // -1 sentinel with is_error: true (bash_tool.rs) — the daemon's
          // verdict must not ride through as a plausible code.
          type: "tool_result",
          tool_use_id: "e",
          output: { exit_code: -1 },
          is_error: true,
        },
        { type: "tool_use", tool_name: "Bash", tool_use_id: "f" },
        {
          type: "tool_result",
          tool_use_id: "f",
          output: { exit_code: 0 },
          is_error: true,
        },
        { type: "tool_use", tool_name: "WebFetch", tool_use_id: "d" },
      ],
      { shared_session_id: "oneshot-y" },
    );
    assert.deepEqual(
      doc.tool_calls.map((t: any) => [t.name, t.exit_code]),
      [
        ["Bash", 0],
        ["Bash", 1],
        ["Bash", 3],
        ["Bash", 1],
        ["Bash", 1],
        ["WebFetch", null],
      ],
    );
  });

  test("fail-closed permission asks are counted in denials, auto-approved are not", async () => {
    const denied = await runJsonTurn(
      [
        {
          type: "permission_request",
          tool_use_id: "p1",
          tool_name: "Bash",
        },
        { type: "assistant_chunk", content: "ok" },
      ],
      { shared_session_id: "oneshot-z" },
    );
    assert.equal(denied.doc.denials, 1);
    assert.deepEqual(denied.decisions, ["deny"]);

    const allowed = await runJsonTurn(
      [
        {
          type: "permission_request",
          tool_use_id: "p1",
          tool_name: "Bash",
        },
        { type: "assistant_chunk", content: "ok" },
      ],
      { shared_session_id: "oneshot-z" },
      { autoApprove: true },
    );
    assert.equal(allowed.doc.denials, 0);
    assert.deepEqual(allowed.decisions, ["allow"]);
  });

  test("turn failure document carries the same meta fields", async () => {
    const { doc, exitCode } = await runJsonTurn(
      [
        { type: "turn_start", turn_id: 1 },
        { type: "tool_use", tool_name: "Bash", tool_use_id: "t1" },
        { type: "error", code: "E_PROVIDER", message: "provider 5xx" },
      ],
      { shared_session_id: "oneshot-err" },
      { sessionExplicit: true },
    );
    assert.equal(exitCode, 1);
    assert.equal(doc.success, false);
    assert.equal(doc.session_id, "oneshot-err");
    assert.equal(doc.resumed, true);
    assert.equal(doc.turns, 1);
    assert.equal(doc.model_calls, 1);
    assert.equal(doc.tool_calls[0].name, "Bash");
    assert.equal(doc.tool_calls[0].exit_code, null);
    assert.equal(doc.denials, 0);
  });

  test("RPC failure document carries the same meta fields", async () => {
    const { doc, exitCode } = await runJsonTurn(
      [
        { type: "turn_start", turn_id: 1 },
        { type: "assistant_chunk", content: "partial" },
      ],
      { shared_session_id: "oneshot-rpc" },
      { throwAfterEvents: true },
    );
    assert.equal(exitCode, 1);
    assert.equal(doc.success, false);
    assert.equal(doc.session_id, "oneshot-rpc");
    assert.equal(doc.resumed, false);
    assert.equal(doc.turns, 1);
    assert.equal(doc.model_calls, 1);
    assert.deepEqual(doc.tool_calls, []);
    assert.equal(doc.denials, 0);
  });

  test("no session id at all still reports resumed false and counts", async () => {
    const { doc } = await runJsonTurn([
      { type: "assistant_chunk", content: "x" },
    ]);
    assert.equal(doc.success, true);
    assert.equal(doc.resumed, false);
    assert.equal(doc.turns, 1);
    assert.equal(doc.model_calls, 1);
    assert.ok(!("session_id" in doc));
    assert.ok(!("shared_session_id" in doc));
  });

  test("daemon-reported resumed wins over client intent (M-3)", async () => {
    const daemonSaysNo = await runJsonTurn(
      [{ type: "assistant_chunk", content: "fresh" }],
      { shared_session_id: "never-used" },
      {
        sessionExplicit: true,
        initResult: { resumed: false, message_count: 0 },
      },
    );
    assert.equal(daemonSaysNo.doc.resumed, false);

    const daemonSaysYes = await runJsonTurn(
      [{ type: "assistant_chunk", content: "history" }],
      { shared_session_id: "oneshot-new" },
      {
        sessionExplicit: false,
        initResult: { resumed: true, message_count: 7 },
      },
    );
    assert.equal(daemonSaysYes.doc.resumed, true);

    const emptyExplicit = await runJsonTurn(
      [{ type: "assistant_chunk", content: "x" }],
      { shared_session_id: "never-used" },
      { sessionExplicit: true, initResult: { message_count: 0 } },
    );
    assert.equal(emptyExplicit.doc.resumed, false);
  });

  test("initialize failure still carries meta (L-1)", async () => {
    const { doc, exitCode } = await runJsonTurn(
      [],
      { shared_session_id: "oneshot-init" },
      { throwOnInitialize: true, sessionExplicit: true },
    );
    assert.equal(exitCode, 1);
    assert.equal(doc.success, false);
    assert.equal(doc.session_id, "oneshot-init");
    assert.equal(doc.resumed, false);
    assert.equal(doc.turns, 1);
    assert.deepEqual(doc.tool_calls, []);
    assert.equal(doc.denials, 0);
  });

  test("sub-agent turn_start does not inflate turns/model_calls (L-5)", async () => {
    const { doc } = await runJsonTurn(
      [
        { type: "turn_start", turn_id: 1 },
        {
          type: "turn_start",
          turn_id: 2,
          parent_turn_id: 1,
          agent_label: "sub-agent:builder",
        },
        { type: "assistant_chunk", content: "done" },
        { type: "result", status: "complete", text: "done" },
      ],
      { shared_session_id: "oneshot-sub" },
    );
    assert.equal(doc.turns, 1);
    assert.equal(doc.model_calls, 1);
  });
});

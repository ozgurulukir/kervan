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
  opts: { autoApprove?: boolean; throwAfterEvents?: boolean } = {},
): Promise<{ doc: any; exitCode: number; decisions: string[] }> {
  const logs: string[] = [];
  const decisions: string[] = [];
  const origLog = console.log;
  const origExit = process.exitCode;
  console.log = (...args: unknown[]) => logs.push(args.map(String).join(" "));
  let handler: ((p: unknown) => unknown) | null = null;
  const fakeClient = {
    async request(method: string) {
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

  test("explicit --resume/--session run reports resumed true", async () => {
    const { doc } = await runJsonTurn(
      [{ type: "assistant_chunk", content: "from history" }],
      {
        shared_session_id: "my-session",
        shared_session_explicit: true,
      },
    );
    assert.equal(doc.session_id, "my-session");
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
      { shared_session_id: "oneshot-err", shared_session_explicit: true },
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
});

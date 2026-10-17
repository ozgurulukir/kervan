// Form round-trip handler tests (#159). The gateway validates correlated
// SmartUI form submissions, forwards the same agent-visible chat prompt the
// old fire-and-forget path produced, and echoes formAck outcomes back over
// the socket: an immediate "submitted" ack, then a terminal ack when the
// daemon settles the submitMessage RPC. These tests pin the contract the
// renderer's feedback fold depends on: malformed payloads never forward and
// reply with a failure ack, valid payloads forward byte-compatible prompts,
// and every forward path (resolve / reject) settles into exactly one
// terminal ack and releases the pending-turn guard.
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  FORM_PROMPT_PREFIX,
  handleFormAction,
  parseFormSubmission,
  type FormDeps,
  type FormIpcTarget,
  type FormSocket,
} from "./formChannel.js";

class FakeSocket implements FormSocket {
  sent: string[] = [];
  send(data: string): void {
    this.sent.push(data);
  }
  replies(): Array<Record<string, unknown>> {
    return this.sent.map((m) => JSON.parse(m) as Record<string, unknown>);
  }
}

class FakeIpc implements FormIpcTarget {
  calls: Array<{
    method: string;
    params: unknown;
    timeoutMs: number | undefined;
  }> = [];
  pending: Array<{
    resolve: (v: unknown) => void;
    reject: (e: unknown) => void;
  }> = [];
  request(
    method: string,
    params?: unknown,
    timeoutMs?: number,
  ): Promise<unknown> {
    this.calls.push({ method, params, timeoutMs });
    return new Promise((resolve, reject) =>
      this.pending.push({ resolve, reject }),
    );
  }
}

class RecordingTurns {
  begun = 0;
  ended = 0;
  begin(): void {
    this.begun++;
  }
  end(): void {
    this.ended++;
  }
}

function makeDeps(ipc: FakeIpc, turns: RecordingTurns): FormDeps {
  return { ipc, beginTurn: () => turns.begin(), endTurn: () => turns.end() };
}

const validForm = {
  form: "deploy",
  action: "apply",
  values: { target: "staging", dry_run: false },
};

describe("parseFormSubmission", () => {
  test("accepts the renderer's payload shape", () => {
    assert.deepEqual(parseFormSubmission(validForm), validForm);
  });

  test("rejects malformed payloads", () => {
    assert.equal(parseFormSubmission(null), null);
    assert.equal(parseFormSubmission("apply"), null);
    assert.equal(parseFormSubmission([validForm]), null);
    assert.equal(parseFormSubmission({ action: "a", values: {} }), null);
    assert.equal(
      parseFormSubmission({ form: "", action: "a", values: {} }),
      null,
    );
    assert.equal(parseFormSubmission({ form: "f", values: {} }), null);
    assert.equal(
      parseFormSubmission({ form: "f", action: "a", values: "nope" }),
      null,
    );
    assert.equal(parseFormSubmission({ form: "f", action: "a" }), null);
  });
});

describe("handleFormAction", () => {
  test("malformed payloads fail without a forward", () => {
    const ws = new FakeSocket();
    const ipc = new FakeIpc();
    const turns = new RecordingTurns();
    handleFormAction(makeDeps(ipc, turns), ws, { id: "f1", form: 42 });
    const [reply] = ws.replies();
    assert.equal(reply.type, "formAck");
    assert.equal(reply.id, "f1");
    assert.equal(reply.ok, false);
    assert.match(String(reply.message), /malformed/);
    assert.equal(ipc.calls.length, 0);
    assert.equal(turns.begun, 0);
  });

  test("messages without a correlation id are ignored", () => {
    const ws = new FakeSocket();
    const ipc = new FakeIpc();
    handleFormAction(makeDeps(ipc, new RecordingTurns()), ws, {
      form: validForm,
    });
    assert.deepEqual(ws.replies(), []);
    assert.equal(ipc.calls.length, 0);
  });

  test("a valid submission acks submitted and forwards the exact prompt", () => {
    const ws = new FakeSocket();
    const ipc = new FakeIpc();
    const turns = new RecordingTurns();
    handleFormAction(makeDeps(ipc, turns), ws, { id: "f7", form: validForm });
    // Immediate acceptance ack — the forward is in flight.
    assert.deepEqual(ws.replies(), [
      { type: "formAck", id: "f7", ok: true, message: "submitted" },
    ]);
    // The prompt is byte-compatible with the old fire-and-forget path.
    assert.equal(ipc.calls.length, 1);
    assert.equal(ipc.calls[0].method, "submitMessage");
    assert.deepEqual(ipc.calls[0].params, {
      prompt: FORM_PROMPT_PREFIX + JSON.stringify(validForm),
    });
    // A submit spans a whole agent turn — no timeout.
    assert.equal(ipc.calls[0].timeoutMs, 0);
    // The turn guard is held while the forward is in flight.
    assert.equal(turns.begun, 1);
    assert.equal(turns.ended, 0);
  });

  test("a settled forward acks completion and releases the turn guard", async () => {
    const ws = new FakeSocket();
    const ipc = new FakeIpc();
    const turns = new RecordingTurns();
    handleFormAction(makeDeps(ipc, turns), ws, { id: "f2", form: validForm });
    ipc.pending[0].resolve({ success: true });
    await new Promise((r) => setTimeout(r, 0));
    assert.deepEqual(ws.replies()[1], {
      type: "formAck",
      id: "f2",
      ok: true,
      message: "agent turn completed",
    });
    assert.equal(turns.ended, 1);
  });

  test("a rejected forward acks the failure and releases the turn guard", async () => {
    const ws = new FakeSocket();
    const ipc = new FakeIpc();
    const turns = new RecordingTurns();
    handleFormAction(makeDeps(ipc, turns), ws, { id: "f3", form: validForm });
    ipc.pending[0].reject(new Error("daemon disconnected"));
    await new Promise((r) => setTimeout(r, 0));
    assert.deepEqual(ws.replies()[1], {
      type: "formAck",
      id: "f3",
      ok: false,
      message: "daemon disconnected",
    });
    assert.equal(turns.ended, 1);
  });

  test("non-Error rejections still ack a string message", async () => {
    const ws = new FakeSocket();
    const ipc = new FakeIpc();
    const turns = new RecordingTurns();
    handleFormAction(makeDeps(ipc, turns), ws, { id: "f4", form: validForm });
    ipc.pending[0].reject("boom");
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(ws.replies()[1].message, "boom");
    assert.equal(turns.ended, 1);
  });
});

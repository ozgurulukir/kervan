// Form round-trip handler tests (#159). The gateway validates correlated
// SmartUI form submissions, forwards the same agent-visible chat prompt the
// old fire-and-forget path produced, and echoes formAck outcomes back over
// the socket: an immediate "submitted" ack, then a terminal ack when the
// daemon settles the submitMessage RPC. These tests pin the contract the
// renderer's feedback fold depends on: malformed payloads never forward and
// reply with a failure ack, valid payloads forward byte-compatible prompts,
// and every forward path (resolve / reject) settles into exactly one
// terminal ack and releases the pending-turn guard.
//
// The last test is bridge-shaped: the app.js smartui:form listener rewaps
// the renderer's envelope into the wire payload, and the unit tests on
// either side of that bridge cannot see each other — so it rebuilds the
// wire payload from formSubmitPayload's output (the renderer's public
// shape) and pins the forwarded prompt. smartuiTestSetup is imported
// BEFORE public/smartui.js so the stub window exists when the IIFE loads.
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";
import {
  FORM_PROMPT_PREFIX,
  MAX_FORM_ID_CHARS,
  handleFormAction,
  parseFormSubmission,
  type FormDeps,
  type FormIpcTarget,
  type FormSocket,
} from "./formChannel.js";
import type { SubmitMessageParams, SubmitMessageResult } from "kervan-ipc";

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
    resolve: (v: SubmitMessageResult) => void;
    reject: (e: unknown) => void;
  }> = [];
  request(
    method: "submitMessage",
    params?: SubmitMessageParams,
    timeoutMs?: number,
  ): Promise<SubmitMessageResult> {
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

  test("whitelist-rebuilds the payload to exactly form/action/values", () => {
    // Extra keys on the wire payload must never leak into the agent-visible
    // prompt — the [smartui:form] body is a stable contract.
    const out = parseFormSubmission({ ...validForm, forged: "key", id: "x" });
    assert.deepEqual(out, validForm);
    assert.deepEqual(Object.keys(out ?? {}), ["form", "action", "values"]);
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

  test("an oversized correlation id fails closed without a forward", () => {
    // Bounded ids keep ack echoes and log lines sane; an oversized id
    // cannot be acked, so the submitting form times out to its error state.
    const ws = new FakeSocket();
    const ipc = new FakeIpc();
    handleFormAction(makeDeps(ipc, new RecordingTurns()), ws, {
      id: "f".repeat(MAX_FORM_ID_CHARS + 1),
      form: validForm,
    });
    assert.deepEqual(ws.replies(), []);
    assert.equal(ipc.calls.length, 0);
    // Exactly at the bound is still acceptable.
    const ok = new FakeSocket();
    const okIpc = new FakeIpc();
    handleFormAction(makeDeps(okIpc, new RecordingTurns()), ok, {
      id: "f".repeat(MAX_FORM_ID_CHARS),
      form: validForm,
    });
    assert.equal(ok.replies()[0].ok, true);
    assert.equal(okIpc.calls.length, 1);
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

  test("a bridge-rebuilt renderer payload forwards the legacy prompt", async () => {
    // Integration pin: the renderer's envelope carries `form` as the NAME
    // string; the app.js bridge must rebuild the submission object before
    // it hits the wire. Feeding the handler the raw envelope (form: "x")
    // must fail closed — and feeding it the bridge's rebuild must forward
    // a prompt byte-identical to the old fire-and-forget path.
    const ui = stubWindow.SmartUI as
      | {
          formSubmitPayload: (
            node: unknown,
            values: Record<string, unknown>,
            id: string,
          ) => Record<string, unknown>;
        }
      | undefined;
    assert.ok(ui, "smartui.js must publish window.SmartUI on import");
    const m = ui.formSubmitPayload(
      { name: "deploy", action: "apply" },
      { target: "staging" },
      "f9",
    );
    // The raw envelope is NOT a valid wire payload — the bridge rewraps it.
    const raw = new FakeSocket();
    const rawIpc = new FakeIpc();
    handleFormAction(makeDeps(rawIpc, new RecordingTurns()), raw, {
      id: m.id,
      form: m.form,
    });
    assert.equal(raw.replies()[0].ok, false);
    assert.equal(rawIpc.calls.length, 0);
    // The bridge's rebuild — exact app.js shape and key order.
    const ws = new FakeSocket();
    const ipc = new FakeIpc();
    handleFormAction(makeDeps(ipc, new RecordingTurns()), ws, {
      id: m.id,
      form: { form: m.form, action: m.action, values: m.values },
    });
    assert.equal(ipc.calls.length, 1);
    assert.deepEqual(ipc.calls[0].params, {
      prompt:
        FORM_PROMPT_PREFIX +
        JSON.stringify({
          form: "deploy",
          action: "apply",
          values: { target: "staging" },
        }),
    });
  });
});

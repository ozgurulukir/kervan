// SmartUI form round-trip tests (#159). Statically imports the browser
// IIFE public/smartui.js (see smartuiTestSetup.ts for the stub ordering)
// and exercises the pure form helpers exported on window.SmartUI:
// formSubmitPayload (correlated wire payload) and formFeedbackNext (the
// inline feedback state machine the form folds acks through).
//
// The residual: form submissions were fire-and-forget — the operator got
// no confirmation anything happened. The renderer now stamps a page-unique
// id on every submit, dispatches it to the page bridge, and folds the
// gateway's formAck messages into inline feedback: pending → success /
// error, latest ack wins, first error sticks, and a pending state past its
// deadline fails as a timeout that nothing can resurrect (a socket that
// died before the ack must not sit at "sending…" forever).
import { test } from "node:test";
import assert from "node:assert/strict";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

interface FeedbackState {
  id: string;
  phase: "pending" | "success" | "error";
  message: string;
  deadline: number;
}

interface FormApi {
  formSubmitPayload: (
    node: unknown,
    values: Record<string, unknown>,
    id: string,
  ) => Record<string, unknown>;
  formFeedbackNext: (
    state: FeedbackState | null,
    msg: unknown,
    now: number,
  ) => FeedbackState | null;
  partitionLiveForms: (entries: unknown) => {
    live: unknown[];
    detached: unknown[];
  };
}

function loadSmartUi(): FormApi {
  const api = stubWindow.SmartUI as FormApi | undefined;
  assert.ok(api, "smartui.js must publish window.SmartUI on import");
  return api;
}

const pendingAt = (id: string, deadline: number): FeedbackState => ({
  id,
  phase: "pending",
  message: "",
  deadline,
});

test("formSubmitPayload stamps the id outside the agent-visible form shape", async () => {
  const ui = loadSmartUi();
  const values = { target: "staging" };
  assert.deepEqual(
    ui.formSubmitPayload({ name: "deploy", action: "apply" }, values, "f1"),
    {
      id: "f1",
      form: "deploy",
      action: "apply",
      values,
    },
  );
  // Spec defaults survive: unnamed forms submit as "form"/"submit".
  assert.deepEqual(ui.formSubmitPayload({}, { a: 1 }, "f2"), {
    id: "f2",
    form: "form",
    action: "submit",
    values: { a: 1 },
  });
});

test("formFeedbackNext folds acks latest-wins until the first error", async () => {
  const ui = loadSmartUi();
  const state = pendingAt("f1", 1000);
  // Immediate acceptance ack.
  const sent = ui.formFeedbackNext(
    state,
    { id: "f1", ok: true, message: "submitted" },
    500,
  );
  assert.equal(sent?.phase, "success");
  assert.equal(sent?.message, "submitted");
  // The terminal completion ack updates the note (latest wins).
  const done = ui.formFeedbackNext(
    sent,
    { id: "f1", ok: true, message: "agent turn completed" },
    600,
  );
  assert.equal(done?.phase, "success");
  assert.equal(done?.message, "agent turn completed");
  // A later failure corrects an earlier success — forward errors must be
  // visible even after the "submitted" ack.
  const failed = ui.formFeedbackNext(
    done,
    { id: "f1", ok: false, message: "daemon disconnected" },
    700,
  );
  assert.equal(failed?.phase, "error");
  assert.equal(failed?.message, "daemon disconnected");
  // The first error sticks: no success resurrection afterwards.
  assert.equal(
    ui.formFeedbackNext(failed, { id: "f1", ok: true, message: "late" }, 800),
    failed,
  );
});

test("formFeedbackNext ignores acks for other ids and junk messages", async () => {
  const ui = loadSmartUi();
  const state = pendingAt("f1", 1000);
  // A different submission's ack must not settle this one.
  assert.equal(
    ui.formFeedbackNext(state, { id: "f2", ok: true, message: "x" }, 500),
    state,
  );
  // Missing / malformed messages change nothing before the deadline.
  assert.equal(ui.formFeedbackNext(state, null, 500), state);
  assert.equal(ui.formFeedbackNext(state, "formAck", 500), state);
  assert.equal(ui.formFeedbackNext(state, undefined, 500), state);
  // A null state (nothing in flight) stays null.
  assert.equal(ui.formFeedbackNext(null, { id: "f1", ok: true }, 500), null);
});

test("formFeedbackNext times a pending submission out exactly once", async () => {
  const ui = loadSmartUi();
  const state = pendingAt("f1", 1000);
  // Before the deadline: still pending.
  assert.equal(ui.formFeedbackNext(state, null, 999), state);
  // At/after the deadline: the fold fails the state as a timeout…
  const timedOut = ui.formFeedbackNext(state, null, 1000);
  assert.equal(timedOut?.phase, "error");
  assert.match(timedOut?.message ?? "", /timeout/);
  // …and nothing clears it — a late ack for the same id is ignored.
  assert.equal(
    ui.formFeedbackNext(
      timedOut,
      { id: "f1", ok: true, message: "submitted" },
      2000,
    ),
    timedOut,
  );
});

test("partitionLiveForms splits the form registry for the shared ack dispatch (#182)", async () => {
  const ui = loadSmartUi();
  // The teardown contract (issue #182): per-form window listeners only
  // self-released when the NEXT ack fired while the form was already
  // detached, so a removed form kept its listener + closure alive. The
  // shared dispatch folds connected forms and reaps detached ones.
  const live = { f: { isConnected: true }, fold: () => {} };
  const gone = { f: { isConnected: false }, fold: () => {} };
  const parts = ui.partitionLiveForms([live, gone]);
  assert.deepEqual(parts.live, [live], "connected forms stay in the fold set");
  assert.deepEqual(
    parts.detached,
    [gone],
    "detached forms are reaped, never folded again",
  );
  // Junk entries (no form ref) count as detached — never folded.
  assert.equal(ui.partitionLiveForms([{ fold: () => {} }]).detached.length, 1);
  assert.equal(ui.partitionLiveForms([]).live.length, 0);
});

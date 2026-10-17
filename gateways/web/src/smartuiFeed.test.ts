// SmartUI activity-feed tone tests (#163). Statically imports the browser
// IIFE public/smartui.js (see smartuiTestSetup.ts for the stub ordering)
// and exercises the pure feedTone helper exported on window.SmartUI.
//
// The bug: feedTone keyed off the event `kind` string only, so a
// `task.completed` or `dispatch.remote` event carrying `ok:false` (the
// mesh gate's node_unreachable verdicts and mid-flight dispatch failures)
// rendered with the green success tone. The fix feeds the whole event to
// the tone decision: an explicit `ok === false` is a failure regardless of
// kind; events without `ok` keep kind-based toning; `mailbox.escalation`
// warns ahead of its info-toned `mailbox.*` siblings (the kind is
// whitelisted in the daemon's feed but not yet emitted live).
//
// Event shapes below mirror the JSONL wire format: extras are merged flat
// into the top-level record by the feed emitter (mesh/events_feed.rs), so
// `ok` sits beside `kind`, not under a nested `extras`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

interface FeedApi {
  feedTone: (ev: unknown) => string;
}

function loadSmartUi(): FeedApi {
  const api = stubWindow.SmartUI as FeedApi | undefined;
  assert.ok(api, "smartui.js must publish window.SmartUI on import");
  return api;
}

const ev = (kind: string, extra: object = {}) => ({
  ts: "2026-10-16T00:00:00Z",
  kind,
  ...extra,
});

test("feedTone tones ok:false as failure regardless of kind", async () => {
  const ui = loadSmartUi();
  // The #163 case: remote gate/mid-flight failures emit under the
  // success-sounding dispatch.remote kind.
  assert.equal(
    ui.feedTone(
      ev("dispatch.remote", { ok: false, reason: "node_unreachable" }),
    ),
    "error",
  );
  // Failed runs also report through task.completed.
  assert.equal(ui.feedTone(ev("task.completed", { ok: false })), "error");
  // The verdict wins even for kinds that would tone accent/info.
  assert.equal(ui.feedTone(ev("session.wake", { ok: false })), "error");
  assert.equal(ui.feedTone(ev("mailbox.delivered", { ok: false })), "error");
});

test("feedTone keeps kind-based toning without an ok verdict", async () => {
  const ui = loadSmartUi();
  // No ok field: the successful dispatch.remote stays success-toned.
  assert.equal(ui.feedTone(ev("dispatch.remote")), "ok");
  assert.equal(ui.feedTone(ev("dispatch.remote", { ok: true })), "ok");
  assert.equal(ui.feedTone(ev("task.completed")), "ok");
  assert.equal(ui.feedTone(ev("fixture.run.end")), "ok");
  assert.equal(ui.feedTone(ev("session.wake")), "accent");
  assert.equal(ui.feedTone(ev("mailbox.delivered")), "info");
  assert.equal(ui.feedTone(ev("dispatch.crash")), "error");
  assert.equal(ui.feedTone(ev("something.warned")), "warn");
});

test("feedTone warns on mailbox.escalation", async () => {
  const ui = loadSmartUi();
  // Escalation must not fall through to the info-toned /mailbox/ family.
  assert.equal(ui.feedTone(ev("mailbox.escalation")), "warn");
  // …but a delivered message stays info.
  assert.equal(ui.feedTone(ev("mailbox.delivered")), "info");
});

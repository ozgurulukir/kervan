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
//
// The mergeFeedRows tests pin the rotation-merged feed view (#159 item 5):
// the log rotates to live.1.jsonl and the rotation-aware watcher re-serves
// the new file, which used to reset the operator's visible history at
// every rollover. The merge unions the previous window with the fresh
// body, dedupes by event identity (ts + kind + correlation_id — the feed
// has no sequence numbers), and keeps the newest FEED_MAX_ROWS.
//
// #317 adds the tier-1 client-side search: feedFilter (pure substring match
// over the fields a row renders), feedView (filter → junk drop → cap →
// newest-first) and feedSig (the rebuild signature, which now carries the
// normalised query — without it a keystroke changed nothing the render gate
// could see and typing rebuilt nothing).
import { test } from "node:test";
import assert from "node:assert/strict";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

interface FeedApi {
  feedTone: (ev: unknown) => string;
  mergeFeedRows: (prev: unknown, next: unknown, cap: number) => unknown[];
  feedFilter: (rows: unknown, query: unknown) => unknown[];
  feedView: (rows: unknown, query: unknown) => unknown[];
  feedSig: (view: unknown, query: unknown) => string;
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

test("feedTone warns on fixture.run.skip governance skips (#172)", async () => {
  const ui = loadSmartUi();
  // A hop-limit / quiet-hours rejection is an audit event, not a success:
  // without the pin it falls through to the default green tone (the kind
  // matches neither the error nor the warn regexes).
  assert.equal(
    ui.feedTone(
      ev("fixture.run.skip", {
        reason: "hop limit reached (chain sched:mailbox-duty:1752478800000)",
        fixture: "mailbox-duty",
      }),
    ),
    "warn",
  );
  // Successful fixture runs stay success-toned.
  assert.equal(ui.feedTone(ev("fixture.run.end", { ok: true })), "ok");
});

// ── rotation-merged feed view (#159 item 5) ──────────────────────

/** Events with distinct timestamps, oldest first. */
const tick = (n: number, kind = "session.wake") => ({
  ts: "2026-10-16T00:00:" + String(n).padStart(2, "0") + "Z",
  kind,
});

test("mergeFeedRows keeps prior history across a rotation", async () => {
  const ui = loadSmartUi();
  // Previous generation (about to rotate away) and the new generation the
  // rotation-aware watcher serves after the recreate. The operator's
  // visible history must not reset with the file.
  const prev = [tick(1), tick(2), tick(3)];
  const next = [tick(4)];
  assert.deepEqual(ui.mergeFeedRows(prev, next, 200), [
    tick(1),
    tick(2),
    tick(3),
    tick(4),
  ]);
});

test("mergeFeedRows dedupes the tail-window overlap by event identity", async () => {
  const ui = loadSmartUi();
  // A normal append serves the last N rows — the overlap appears in both
  // bodies and must render once.
  const overlap = tick(3);
  assert.deepEqual(
    ui.mergeFeedRows([tick(2), overlap], [overlap, tick(4)], 200),
    [tick(2), tick(3), tick(4)],
  );
  // Identity is ts + kind + correlation_id (the feed has no sequence
  // numbers): same ts with a different kind is a different event.
  assert.equal(
    ui.mergeFeedRows([tick(3, "session.wake")], [tick(3, "session.end")], 200)
      .length,
    2,
  );
  const m1 = { ...tick(3, "mailbox.delivered"), correlation_id: "m1" };
  const m2 = { ...tick(3, "mailbox.delivered"), correlation_id: "m2" };
  assert.equal(ui.mergeFeedRows([m1], [m2], 200).length, 2);
});

test("mergeFeedRows keeps the newest cap rows of the union", async () => {
  const ui = loadSmartUi();
  const prev = [tick(1), tick(2), tick(3), tick(4), tick(5)];
  // The merged window never grows past the existing feed cap: the oldest
  // prior entries drop once the new generation alone covers the window.
  assert.deepEqual(ui.mergeFeedRows(prev, [tick(6)], 3), [
    tick(4),
    tick(5),
    tick(6),
  ]);
});

test("mergeFeedRows tolerates junk bodies and framing-less rows", async () => {
  const ui = loadSmartUi();
  // Non-array bodies and non-object rows degrade to the clean subset.
  assert.deepEqual(ui.mergeFeedRows(undefined, [tick(1)], 200), [tick(1)]);
  assert.deepEqual(ui.mergeFeedRows([tick(1)], "nope", 200), [tick(1)]);
  assert.deepEqual(ui.mergeFeedRows([null, "x", tick(1)], [tick(2)], 200), [
    tick(1),
    tick(2),
  ]);
  // Unparseable lines arrive as { line } with no framing — identity falls
  // back to full content, so distinct junk survives and repeats dedupe.
  const junk1 = { line: "not json" };
  const junk2 = { line: "still not json" };
  assert.deepEqual(ui.mergeFeedRows([junk1], [junk1, junk2], 200), [
    junk1,
    junk2,
  ]);
});

// ── tier-1 client-side feed search (#317) ───────────────────────
// The panel searches the rotation-merged window it already holds: the
// filter is pure, the query is never interpolated anywhere, and the rebuild
// signature carries the normalised query so a keystroke actually re-renders
// (a response of "no rebuild, nothing changed" was the trap here).

test("feedFilter returns the rows array unchanged for an empty query", async () => {
  const ui = loadSmartUi();
  const rows = [tick(1), tick(2), tick(3)];
  // Identity, not a copy: the unfiltered render path must stay allocation-
  // free, and the merged window is handed straight through.
  assert.ok(ui.feedFilter(rows, "") === rows);
  assert.ok(ui.feedFilter(rows, "   ") === rows);
  assert.ok(ui.feedFilter(rows, "  \t\n ") === rows);
  assert.ok(ui.feedFilter(rows, undefined) === rows);
  assert.ok(ui.feedFilter(rows, null) === rows);
});

test("feedFilter matches across every field the row renders", async () => {
  const ui = loadSmartUi();
  const row = {
    ts: "2026-10-16T12:34:56Z",
    kind: "dispatch.remote",
    agent: "reviewer",
    alias: "peer-b",
    node: "urn:kervan:node:abc12345",
    correlation_id: "corr-42",
    reason: "node_unreachable",
  };
  const rows = [tick(1), row];
  const hits = (q: string) => ui.feedFilter(rows, q).length;
  assert.equal(hits("dispatch"), 1); // kind
  assert.equal(hits("reviewer"), 1); // agent
  assert.equal(hits("peer-b"), 1); // alias
  assert.equal(hits("abc12345"), 1); // node (urn form)
  assert.equal(hits("corr-42"), 1); // correlation id
  assert.equal(hits("12:34:56"), 1); // ts, as rendered
  assert.equal(hits("node_unreachable"), 1); // summary extras (reason)
  // …and a match is the row itself, not a copy of the window.
  assert.deepEqual(ui.feedFilter(rows, "corr-42"), [row]);
});

test("feedFilter is case-insensitive and trims the query", async () => {
  const ui = loadSmartUi();
  const rows = [
    ev("Dispatch.Remote", { agent: "Reviewer" }),
    ev("fixture.run.skip", { reason: "hop limit reached" }),
  ];
  assert.equal(ui.feedFilter(rows, "dispatch.remote").length, 1);
  assert.equal(ui.feedFilter(rows, "DISPATCH.REMOTE").length, 1);
  assert.equal(ui.feedFilter(rows, "  reviewer  ").length, 1);
  assert.equal(ui.feedFilter(rows, "HOP LIMIT").length, 1);
});

test("feedFilter yields an empty list when nothing matches", async () => {
  const ui = loadSmartUi();
  const rows = [tick(1), tick(2)];
  assert.deepEqual(ui.feedFilter(rows, "no-such-kind"), []);
  // Junk bodies and non-object rows degrade like the unfiltered path.
  assert.deepEqual(ui.feedFilter(undefined, "x"), []);
  assert.deepEqual(ui.feedFilter([null, "x", tick(1)], "session.wake"), [
    tick(1),
  ]);
});

test("feedFilter runs before the DOM cap and the view stays capped", async () => {
  const ui = loadSmartUi();
  // 300 merged rows — more than the panel's 200-row window. The oldest row
  // is the only match: filtering after the cap would have dropped it, so
  // this pins "filter first, cap second".
  const rows: unknown[] = [];
  for (let i = 0; i < 300; i++) {
    rows.push({
      ts: "2026-10-16T00:" + String(i).padStart(3, "0") + ":00Z",
      kind: i === 0 ? "legacy.marker" : "task.completed",
    });
  }
  assert.deepEqual(ui.feedFilter(rows, "legacy").length, 1);
  assert.equal(ui.feedView(rows, "legacy").length, 1);
  assert.equal(ui.feedView(rows, "legacy")[0], rows[0]);
  // The drawn list never grows past the cap, filtered or not…
  assert.equal(ui.feedView(rows, "").length, 200);
  // …and the view is newest-first, dropping non-object rows.
  const withJunk = [tick(1), null, "x", tick(2)];
  assert.deepEqual(ui.feedView(withJunk, ""), [tick(2), tick(1)]);
});

test("feedSig changes with the query, so typing rebuilds the list", async () => {
  const ui = loadSmartUi();
  const rows = [
    tick(1, "session.wake"),
    tick(2, "dispatch.remote"),
    tick(3, "mailbox.delivered"),
  ];
  // Same rows, different query → different signature: without the query in
  // the signature the render gate saw "nothing changed" and typing produced
  // no rebuild at all.
  const unfiltered = ui.feedSig(ui.feedView(rows, ""), "");
  const dispatchOnly = ui.feedSig(ui.feedView(rows, "dispatch"), "dispatch");
  const mailboxOnly = ui.feedSig(ui.feedView(rows, "mailbox"), "mailbox");
  assert.notEqual(unfiltered, dispatchOnly);
  assert.notEqual(dispatchOnly, mailboxOnly);
  // A query that leaves the newest visible row untouched still rebuilds.
  assert.notEqual(
    ui.feedSig(ui.feedView(rows, ""), ""),
    ui.feedSig(ui.feedView(rows, ""), "zz"),
  );
  // Normalisation: the gate fires on what the filter sees, so padding and
  // casing do not count as a change (no pointless rebuild per keystroke).
  assert.equal(
    ui.feedSig(ui.feedView(rows, "dispatch"), " dispatch "),
    ui.feedSig(ui.feedView(rows, "DISPATCH"), "DISPATCH"),
  );
  // And an unchanged query over an unchanged window never rebuilds.
  assert.equal(
    ui.feedSig(ui.feedView(rows, "dispatch"), "dispatch"),
    ui.feedSig(ui.feedView(rows, "dispatch"), "dispatch"),
  );
});

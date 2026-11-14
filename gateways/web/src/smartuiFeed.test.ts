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
// #317 adds the tier-1 client-side filter: three ANDed predicates —
// feedMatch (case-insensitive substring over the fields a row renders),
// feedKindMatch (exact kind or `prefix.*` family) and feedToneMatch (the
// same feedTone the row colour uses) — composed by feedPass/feedFilter, plus
// feedView (filter → junk drop → cap → newest-first), feedEmptyText (the
// "n of m rows hidden by filter" line) and feedSig (the rebuild signature:
// normalised filter | visible count : newest ts | hidden count).
//
// The sig must carry the hidden count, not just the visible set: a filter
// that hides EVERYTHING pins the visible count at 0 and the newest ts at "",
// so without it a growing window never changed the signature, no rebuild
// happened, and the panel kept claiming "5 rows hidden" while 8 were hidden.
import { test } from "node:test";
import assert from "node:assert/strict";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

interface FeedApi {
  feedTone: (ev: unknown) => string;
  mergeFeedRows: (prev: unknown, next: unknown, cap: number) => unknown[];
  feedMatch: (ev: unknown, q: unknown) => boolean;
  feedKindMatch: (ev: unknown, kind: unknown) => boolean;
  feedToneMatch: (ev: unknown, tone: unknown) => boolean;
  feedFilterState: (filter: unknown) => {
    q: string;
    kind: string;
    tone: string;
  };
  feedFilterActive: (filter: unknown) => boolean;
  feedPass: (ev: unknown, filter: unknown) => boolean;
  feedFilter: (rows: unknown, filter: unknown) => unknown[];
  feedView: (rows: unknown, filter: unknown) => unknown[];
  feedEmptyText: (
    visible: unknown,
    hidden: unknown,
    emptyText?: unknown,
  ) => string;
  feedSig: (view: unknown, filter: unknown, hidden?: unknown) => string;
  feedKindOptions: { value: string; label: string }[];
  feedToneOptions: { value: string; label: string }[];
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
  // Stable in → stable out (an unchanged window never re-renders)…
  const stable = ui.feedSig(ui.feedView(rows, "dispatch"), "dispatch");
  assert.equal(stable, ui.feedSig(ui.feedView(rows, "dispatch"), "dispatch"));
  // …but a newer matching row must change it, or the gate would never fire.
  const grown = rows.concat([tick(4, "dispatch.remote")]);
  assert.notEqual(
    stable,
    ui.feedSig(ui.feedView(grown, "dispatch"), "dispatch"),
  );
});

// ── composed filters: text AND kind AND tone (#317) ─────────────
// AC2: "text/kind/tone filters compose". The three predicates are pure and
// ANDed; each axis normalises independently, and an unconstrained filter
// stays on the identity path (no copy, no behaviour change).

/** A small fleet window with one row per shape the toolbar targets. */
const fleetRows = () => [
  { ts: "2026-10-16T00:00:01Z", kind: "session.wake", agent: "orchestrator" },
  {
    ts: "2026-10-16T00:00:02Z",
    kind: "dispatch.remote",
    agent: "reviewer",
    ok: true,
  },
  {
    ts: "2026-10-16T00:00:03Z",
    kind: "dispatch.remote",
    agent: "reviewer",
    ok: false,
    reason: "node_unreachable",
  },
  { ts: "2026-10-16T00:00:04Z", kind: "fixture.run.skip", reason: "hop limit" },
  { ts: "2026-10-16T00:00:05Z", kind: "mailbox.delivered", agent: "courier" },
  { ts: "2026-10-16T00:00:06Z", kind: "mailbox.escalation", agent: "courier" },
  { ts: "2026-10-16T00:00:07Z", kind: "trust.revoked", canonical_path: "/ws" },
];

test("feedKindMatch selects an exact kind or a .* family", async () => {
  const ui = loadSmartUi();
  // No selector = no constraint.
  assert.equal(ui.feedKindMatch({ kind: "trust.granted" }, ""), true);
  assert.equal(ui.feedKindMatch({ line: "junk" }, undefined), true);
  // Exact kinds are exact — a bare prefix is not a kind match…
  assert.equal(
    ui.feedKindMatch({ kind: "dispatch.remote" }, "dispatch.remote"),
    true,
  );
  assert.equal(
    ui.feedKindMatch({ kind: "dispatch.remote" }, "dispatch"),
    false,
  );
  // …a `prefix.*` value is a family (`fixture.run.*` → end / skip / …).
  assert.equal(
    ui.feedKindMatch({ kind: "fixture.run.skip" }, "fixture.run.*"),
    true,
  );
  assert.equal(
    ui.feedKindMatch({ kind: "fixture.run.end" }, "fixture.run.*"),
    true,
  );
  assert.equal(
    ui.feedKindMatch({ kind: "fixture.runner" }, "fixture.run.*"),
    false,
  );
  assert.equal(
    ui.feedKindMatch({ kind: "mailbox.delivered" }, "mailbox.*"),
    true,
  );
  assert.equal(ui.feedKindMatch({ kind: "trust.revoked" }, "trust.*"), true);
  // Case-insensitive, and non-rows (junk lines) never pass a real selector.
  assert.equal(
    ui.feedKindMatch({ kind: "Dispatch.Remote" }, "DISPATCH.REMOTE"),
    true,
  );
  assert.equal(ui.feedKindMatch(null, "trust.*"), false);
  assert.equal(ui.feedKindMatch({ line: "not json" }, "trust.*"), false);
  assert.equal(
    ui.feedKindMatch({ kind: "trust.granted" }, "  trust.*  "),
    true,
  );
});

test("feedToneMatch agrees with the row colour feedTone draws", async () => {
  const ui = loadSmartUi();
  // Errors: verdict failure (ok:false under a success-sounding kind) and the
  // kind-toned failure family.
  assert.equal(
    ui.feedToneMatch({ kind: "dispatch.remote", ok: false }, "error"),
    true,
  );
  assert.equal(ui.feedToneMatch({ kind: "trust.revoked" }, "error"), true);
  assert.equal(
    ui.feedToneMatch({ kind: "fixture.run.end", ok: false }, "error"),
    true,
  );
  // Warnings: governance skip + mailbox escalation.
  assert.equal(ui.feedToneMatch({ kind: "fixture.run.skip" }, "warn"), true);
  assert.equal(ui.feedToneMatch({ kind: "mailbox.escalation" }, "warn"), true);
  // A success is in neither bucket; no chip = no constraint.
  assert.equal(
    ui.feedToneMatch({ kind: "dispatch.remote", ok: true }, "error"),
    false,
  );
  assert.equal(
    ui.feedToneMatch({ kind: "dispatch.remote", ok: true }, "warn"),
    false,
  );
  assert.equal(ui.feedToneMatch({ kind: "session.wake" }, ""), true);
  assert.equal(ui.feedToneMatch({ line: "junk" }, ""), true);
  assert.equal(ui.feedToneMatch({ line: "junk" }, "error"), false);
});

test("feedFilter composes text AND kind AND tone", async () => {
  const ui = loadSmartUi();
  const rows = fleetRows();
  const count = (f: unknown) => ui.feedFilter(rows, f).length;

  // Each axis alone.
  assert.equal(count("reviewer"), 2); // text
  assert.equal(count({ kind: "dispatch.remote" }), 2); // exact kind
  assert.equal(count({ kind: "fixture.run.*" }), 1); // kind family
  assert.equal(count({ kind: "mailbox.*" }), 2);
  assert.equal(count({ kind: "trust.*" }), 1);
  assert.equal(count({ tone: "error" }), 2); // ok:false dispatch + trust.revoked
  assert.equal(count({ tone: "warn" }), 2); // fixture.run.skip + escalation

  // Composition is AND, not OR — the whole point of the toolbar.
  assert.equal(count({ q: "reviewer", kind: "dispatch.remote" }), 2);
  assert.equal(
    count({ q: "reviewer", kind: "dispatch.remote", tone: "error" }),
    1,
  );
  assert.equal(count({ q: "reviewer", kind: "fixture.run.*" }), 0); // AND hides
  assert.equal(count({ kind: "mailbox.*", tone: "warn" }), 1); // escalation only
  assert.equal(count({ kind: "mailbox.*", tone: "error" }), 0);
  assert.equal(count({ q: "courier", kind: "mailbox.*", tone: "warn" }), 1);

  // A bare string is shorthand for `{ q }`, so the pre-composition call
  // sites (and the text box) keep working unchanged.
  assert.deepEqual(
    ui.feedFilter(rows, "reviewer"),
    ui.feedFilter(rows, { q: "reviewer" }),
  );
  // The composed row is the row itself, never a copy.
  assert.deepEqual(
    ui.feedFilter(rows, {
      q: "reviewer",
      kind: "dispatch.remote",
      tone: "error",
    }),
    [rows[2]],
  );

  // Unconstrained filters keep the identity path (no allocation, no change).
  assert.ok(ui.feedFilter(rows, {}) === rows);
  assert.ok(ui.feedFilter(rows, { q: "   ", kind: "", tone: "" }) === rows);
  // Unknown tone values degrade to "no tone" instead of hiding the feed.
  assert.ok(ui.feedFilter(rows, { tone: "catastrophe" }) === rows);
  // With a constraint active, junk rows are simply not matched.
  assert.deepEqual(
    ui.feedFilter([null, "x", tick(1)], { kind: "session.wake" }),
    [tick(1)],
  );
});

test("feedFilterState normalises every axis", async () => {
  const ui = loadSmartUi();
  assert.deepEqual(ui.feedFilterState(undefined), {
    q: "",
    kind: "",
    tone: "",
  });
  assert.deepEqual(ui.feedFilterState("  Dispatch  "), {
    q: "dispatch",
    kind: "",
    tone: "",
  });
  assert.deepEqual(
    ui.feedFilterState({ q: " Mailbox ", kind: " MAILBOX.* ", tone: " Warn " }),
    { q: "mailbox", kind: "mailbox.*", tone: "warn" },
  );
  assert.deepEqual(ui.feedFilterState({ tone: "ERROR" }).tone, "error");
  assert.deepEqual(ui.feedFilterState({ tone: "info" }).tone, "");
  assert.equal(ui.feedFilterActive({}), false);
  assert.equal(ui.feedFilterActive("  "), false);
  assert.equal(ui.feedFilterActive({ kind: "trust.*" }), true);
  assert.equal(ui.feedFilterActive({ tone: "warn" }), true);
});

test("feedView applies the composed filter before the cap, newest first", async () => {
  const ui = loadSmartUi();
  const rows = fleetRows();
  const view = ui.feedView(rows, { kind: "mailbox.*" });
  assert.equal(view.length, 2);
  assert.equal((view[0] as { kind: string }).kind, "mailbox.escalation"); // newest
  assert.equal((view[1] as { kind: string }).kind, "mailbox.delivered");
  // Filter first, cap second still holds with a non-text predicate.
  const bulk: unknown[] = [];
  for (let i = 0; i < 300; i++)
    bulk.push({
      ts: "2026-10-16T00:" + String(i).padStart(3, "0") + ":00Z",
      kind: i === 0 ? "legacy.marker" : "task.completed",
    });
  assert.equal(ui.feedView(bulk, { kind: "legacy.marker" }).length, 1);
  assert.equal(ui.feedView(bulk, { tone: "error" }).length, 0);
});

test("the toolbar offers the issue's kind families and tone chips", async () => {
  const ui = loadSmartUi();
  // The controls themselves are DOM; their option tables are pure data, so a
  // test can pin that the tier-1 UX listed in #317 actually exists.
  assert.deepEqual(
    ui.feedKindOptions.map((o) => o.value),
    ["dispatch.remote", "fixture.run.*", "mailbox.*", "trust.*"],
  );
  assert.deepEqual(
    ui.feedToneOptions.map((o) => o.label),
    ["errors only", "warnings only"],
  );
  assert.deepEqual(
    ui.feedToneOptions.map((o) => o.value),
    ["error", "warn"],
  );
});

// ── empty state + truthful hidden counter (#317) ────────────────

/** The exact pipeline the panel's render gate runs, DOM-free — so a test can
 *  assert the strings the operator would see and whether a rebuild fires. */
function renderGate(
  ui: FeedApi,
  rows: unknown[],
  filter: unknown,
  emptyText?: string,
): { sig: string; hidden: number; text: string } {
  const view = ui.feedView(rows, filter);
  const win = ui.feedFilterActive(filter) ? ui.feedView(rows, "") : view;
  const hidden = win.length - view.length;
  return {
    sig: ui.feedSig(view, filter, hidden),
    hidden,
    text: ui.feedEmptyText(view.length, hidden, emptyText),
  };
}

test("feedEmptyText reports n of m rows hidden by filter", async () => {
  const ui = loadSmartUi();
  // The spec'd wording (#317): hidden rows are named, not silently dropped.
  assert.equal(
    ui.feedEmptyText(0, 5, "No fleet events yet."),
    "5 of 5 rows hidden by filter",
  );
  assert.match(
    ui.feedEmptyText(0, 8, undefined),
    /^8 of 8 rows hidden by filter$/,
  );
  assert.equal(
    ui.feedEmptyText(0, 1, undefined),
    "1 of 1 row hidden by filter",
  );
  assert.equal(
    ui.feedEmptyText(0, 12, "Custom."),
    "12 of 12 rows hidden by filter",
  );
  // No hidden rows → the spec's own empty text (and the built-in default).
  assert.equal(
    ui.feedEmptyText(0, 0, "Nothing here yet."),
    "Nothing here yet.",
  );
  assert.equal(ui.feedEmptyText(0, 0, undefined), "No fleet events yet.");
  assert.equal(ui.feedEmptyText(0, 0, ""), "No fleet events yet.");
  // Rows are drawn → there is no empty line at all.
  assert.equal(ui.feedEmptyText(3, 0, "Nothing here yet."), "");
  assert.equal(ui.feedEmptyText(1, 7, "Nothing here yet."), "");
  // Defensive: junk counts never render NaN/undefined into the DOM.
  assert.equal(ui.feedEmptyText(-1, -1, "x"), "x");
  assert.equal(
    ui.feedEmptyText("nope", "nope", undefined),
    "No fleet events yet.",
  );
});

test("the hidden counter stays truthful across re-renders", async () => {
  const ui = loadSmartUi();
  const filter = { q: "zzz" }; // matches nothing — the stale-counter case
  const five = [tick(1), tick(2), tick(3), tick(4), tick(5)];
  const eight = five.concat([tick(6), tick(7), tick(8)]);

  const a = renderGate(ui, five, filter);
  const b = renderGate(ui, eight, filter);

  // Same visible set (0 rows), different hidden count…
  assert.equal(a.hidden, 5);
  assert.equal(b.hidden, 8);
  assert.equal(a.text, "5 of 5 rows hidden by filter");
  assert.equal(b.text, "8 of 8 rows hidden by filter");
  // …and therefore a DIFFERENT signature, so the panel actually rebuilds and
  // the stale "5 rows hidden" line cannot survive a growing window.
  assert.notEqual(a.sig, b.sig);

  // Stable window → stable signature: idle polls still do not rebuild (the
  // hidden count must not make the gate fire spuriously).
  const again = renderGate(ui, eight, filter);
  assert.equal(again.sig, b.sig);

  // A live update that ADDS a matching row moves the row from hidden to
  // visible, and both halves of the line follow.
  const hits = eight.concat([
    { ts: "2026-10-16T00:00:09Z", kind: "zzz.arrived" },
  ]);
  const c = renderGate(ui, hits, filter);
  assert.equal(c.hidden, 8);
  assert.equal(c.text, ""); // a row is drawn → no empty state
  assert.notEqual(c.sig, b.sig);

  // Unfiltered panels never see a hidden count at all — and a genuinely
  // empty feed still falls back to the spec's own empty text.
  const clean = renderGate(ui, eight, "");
  assert.equal(clean.hidden, 0);
  assert.equal(clean.text, ""); // rows are drawn → no empty line
  assert.equal(renderGate(ui, [], "").text, "No fleet events yet.");
});

test("feedSig carries every filter axis and the hidden count", async () => {
  const ui = loadSmartUi();
  const rows = fleetRows();
  // Axes are independent: same rows, different kind/tone → different sig.
  assert.notEqual(
    ui.feedSig(rows, { kind: "mailbox.*" }),
    ui.feedSig(rows, { kind: "trust.*" }),
  );
  assert.notEqual(
    ui.feedSig(rows, { tone: "error" }),
    ui.feedSig(rows, { tone: "warn" }),
  );
  assert.notEqual(
    ui.feedSig(rows, { q: "reviewer" }),
    ui.feedSig(rows, { kind: "mailbox.*" }),
  );
  // Each axis normalises the same way the filter does.
  assert.equal(
    ui.feedSig(rows, { q: " Mailbox ", kind: " MAILBOX.* ", tone: " WARN " }),
    ui.feedSig(rows, { q: "mailbox", kind: "mailbox.*", tone: "warn" }),
  );
  // The hidden count is in the signature on its own (the blocker's probe):
  // identical view + identical filter, different hidden count.
  const view = ui.feedView(rows, "zzz");
  assert.equal(view.length, 0);
  assert.notEqual(ui.feedSig(view, "zzz", 5), ui.feedSig(view, "zzz", 8));
  assert.equal(ui.feedSig(view, "zzz", 5), ui.feedSig(view, "zzz", 5));
  // Absent/negative/junk counts are treated as "nothing hidden", so the
  // pre-#317 two-argument call sites keep their behaviour.
  assert.equal(ui.feedSig(view, "zzz"), ui.feedSig(view, "zzz", 0));
  assert.equal(ui.feedSig(view, "zzz", -3), ui.feedSig(view, "zzz", 0));
  assert.equal(ui.feedSig(view, "zzz", "nope"), ui.feedSig(view, "zzz", 0));
});

// SmartUI telemetry-model tests (24C). Statically imports the browser IIFE
// public/smartui.js (see smartuiTestSetup.ts for the stub ordering) and
// exercises the pure helpers exported on window.SmartUI: teleRow (field
// mapping) and teleGroup (newest-first grouping). These pin the three
// grouping bugs the PR review caught: detail-child tokens must come from
// the flat `tokens` field, in-flight standalone lines must not be swallowed
// by a rollup with agents_detail, and the no-detail fallback must attach
// the standalone lines OLDER than a rollup (the ones after it in the
// newest-first list), never the newer ones. Also pins failed-state
// propagation (ok:false / status:"failed") and the telemetryBar clamps,
// plus #161's dispatch.remote rows: the panel must keep mesh-dispatch
// records (node badge + burn extras rendered only when present) instead of
// filtering them out. #162 item 7 pins the fixture.run.end spend group:
// fixture rows map with isFixture (never a rollup), teleGroup must not
// swallow them into rollup child claiming, and teleFixtureTotals sums the
// group's own runs/tokens/cost apart from the agent task numbers.
import { test } from "node:test";
import assert from "node:assert/strict";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

interface TeleRow {
  ts: unknown;
  agent: string;
  /** fixture.run.end rows only: the wrapper team's sole agent id ("" else). */
  runId: string;
  isRollup: boolean;
  /** #162 item 7: fixture.run.end rows — the separate spend group. */
  isFixture: boolean;
  detail: unknown[] | null;
  tokens: number;
  failed: boolean;
  /** 8-char node badge text ("" when the event carries no node). */
  node: string;
  /** tool_calls burn extra; null when the emitter did not send it. */
  toolCalls: number | null;
  cost: number;
  ms: number;
  turns: number;
  success: unknown;
  agents: number;
  /** fixture.run.end summary text ("" on task rows). */
  summary: string;
}

interface TeleApi {
  telemetryBar: (tokens: number, max: number) => number;
  nodeBadge: (node: unknown) => string;
  teleRow: (ev: unknown) => TeleRow | null;
  teleGroup: (evs: TeleRow[]) => { kind: "rollup" | "agent"; row: TeleRow }[];
  teleRunCount: (groups: unknown) => number;
  teleFixtureTotals: (rows: TeleRow[]) => {
    runs: number;
    tokens: number;
    cost: number;
  };
  teleFixtureGroup: (
    fixtures: TeleRow[],
    max: number,
    cap: number,
  ) => { header: unknown; rows: unknown[] };
  mergeFeedRows: (prev: unknown, next: unknown, cap: number) => unknown[];
  teleCost: (v: number) => string;
  teleDuration: (ms: number) => string;
  teleTrunc: (s: string) => string;
}

function loadSmartUi(): TeleApi {
  const api = stubWindow.SmartUI as TeleApi | undefined;
  assert.ok(api, "smartui.js must publish window.SmartUI on import");
  return api;
}

const agentLine = (
  agent: string,
  tokensIn: number,
  tokensOut: number,
  extra: object = {},
) => ({
  kind: "task.completed",
  ts: "2026-10-16T00:00:00Z",
  agent,
  extras: {
    tokens_in: tokensIn,
    tokens_out: tokensOut,
    cost_usd: 0.01,
    ...extra,
  },
});

const rollup = (detail: object[] | null, extra: object = {}) => ({
  kind: "task.completed",
  ts: "2026-10-16T00:00:00Z",
  agent: "team-rollup",
  extras: {
    rollup: true,
    team_id: "T1",
    success: true,
    agents: 2,
    tokens_total: 150,
    cost_usd: 0.15,
    duration_ms: 5000,
    ...(detail ? { agents_detail: detail } : {}),
    ...extra,
  },
});

test("teleRow maps all three token shapes", async () => {
  const ui = loadSmartUi();
  // Standalone per-agent: in/out split.
  const line = ui.teleRow(agentLine("a1", 60, 40));
  assert.equal(line?.tokens, 100);
  // Rollup header: tokens_total.
  const head = ui.teleRow(rollup(null));
  assert.equal(head?.isRollup, true);
  assert.equal(head?.tokens, 150);
  // agents_detail child: flat `tokens` (regression: this used to read the
  // in/out split and always render 0).
  const child = ui.teleRow({
    kind: "task.completed",
    agent: "a1",
    extras: { tokens: 100, cost_usd: 0.1, status: "completed" },
  });
  assert.equal(child?.tokens, 100);
  assert.equal(child?.isRollup, false);
});

test("teleRow flags failed runs from ok:false and status:failed", async () => {
  const ui = loadSmartUi();
  assert.equal(ui.teleRow(agentLine("a1", 1, 1, { ok: false }))?.failed, true);
  const child = ui.teleRow({
    kind: "task.completed",
    agent: "a2",
    extras: { tokens: 50, status: "failed" },
  });
  assert.equal(child?.failed, true);
  assert.equal(ui.teleRow(agentLine("a3", 1, 1))?.failed, false);
});

test("teleGroup keeps in-flight lines beside a detail rollup (no swallow)", async () => {
  const ui = loadSmartUi();
  const detail = [
    { agent: "a1", status: "completed", tokens: 100, cost_usd: 0.1 },
    { agent: "a2", status: "failed", tokens: 50, cost_usd: 0.05 },
  ];
  // Newest first: b1 finished for an in-flight team, THEN T1's rollup.
  const evs = [
    ui.teleRow(agentLine("b1", 70, 30, { model: "m", turns: 4 })),
    ui.teleRow(rollup(detail)),
  ].filter((r): r is TeleRow => r !== null);
  const groups = ui.teleGroup(evs);
  assert.deepEqual(
    groups.map((g) => [g.kind, g.row.agent]),
    [
      ["agent", "b1"], // in-flight → bare, NOT swallowed
      ["rollup", "team-rollup"],
      ["agent", "a1"], // agents_detail children
      ["agent", "a2"],
    ],
  );
  assert.equal(groups[2].row.tokens, 100); // flat tokens wins
  assert.equal(groups[3].row.failed, true);
});

test("teleGroup fallback attributes OLDER standalone lines to a no-detail rollup", async () => {
  const ui = loadSmartUi();
  // Newest first: in-flight b1, rollup T1 (no agents_detail), then T1's
  // own agents a2/a1. The rollup must claim a2/a1 (older), never b1.
  const evs = [
    ui.teleRow(agentLine("b1", 70, 30)),
    ui.teleRow(rollup(null)),
    ui.teleRow(agentLine("a2", 30, 20)),
    ui.teleRow(agentLine("a1", 60, 40)),
  ].filter((r): r is TeleRow => r !== null);
  const groups = ui.teleGroup(evs);
  assert.deepEqual(
    groups.map((g) => [g.kind, g.row.agent]),
    [
      ["agent", "b1"], // in-flight → bare
      ["rollup", "team-rollup"],
      ["agent", "a2"], // fallback children: the OLDER lines
      ["agent", "a1"],
    ],
  );
});

test("teleGroup skips same-agent duplicates after a detail rollup", async () => {
  const ui = loadSmartUi();
  const detail = [
    { agent: "a1", status: "completed", tokens: 100, cost_usd: 0.1 },
    { agent: "a2", status: "completed", tokens: 50, cost_usd: 0.05 },
  ];
  // Newest first: rollup T1, then its own standalone duplicate lines, then
  // an older-era line whose agent id has no detail twin (must stay bare).
  const evs = [
    ui.teleRow(rollup(detail)),
    ui.teleRow(agentLine("a2", 30, 20)),
    ui.teleRow(agentLine("a1", 60, 40)),
    ui.teleRow(agentLine("legacy", 5, 5)),
  ].filter((r): r is TeleRow => r !== null);
  const groups = ui.teleGroup(evs);
  assert.deepEqual(
    groups.map((g) => [g.kind, g.row.agent]),
    [
      ["rollup", "team-rollup"],
      ["agent", "a1"], // detail children
      ["agent", "a2"],
      ["agent", "legacy"], // orphan → bare, not swallowed
    ],
  );
});

test("telemetryBar clamps and floors", async () => {
  const ui = loadSmartUi();
  assert.equal(ui.telemetryBar(0, 100), 0);
  assert.equal(ui.telemetryBar(50, 0), 0); // no max → no bar
  assert.equal(ui.telemetryBar(50, 100), 50);
  assert.equal(ui.telemetryBar(200, 100), 100); // clamp
  assert.equal(ui.telemetryBar(1, 10_000), 2); // visibility floor
});

test("telemetry formatters degrade honestly", async () => {
  const ui = loadSmartUi();
  assert.equal(ui.teleCost(0.25), "$0.2500");
  assert.equal(ui.teleCost(Number.NaN), "$0.0000");
  assert.equal(ui.teleDuration(900), "900ms");
  assert.equal(ui.teleDuration(5_000), "5s");
  assert.equal(ui.teleDuration(65_400), "1m5s");
  assert.equal(ui.teleDuration(Number.NaN), "—");
  assert.equal(ui.teleTrunc("x".repeat(30)), "x".repeat(23) + "…");
});

// ── #161: dispatch.remote rows (mesh sub-agent dispatch records) ──

test("teleRow keeps dispatch.remote rows with node badge and failure state", async () => {
  const ui = loadSmartUi();
  // Failure-path shape (remote_dispatch/mod.rs): top-level agent = peer
  // alias, ok:false + reason, node = the executing node's URN.
  const failed = ui.teleRow({
    kind: "dispatch.remote",
    ts: "2026-10-16T00:00:00Z",
    node: "urn:kervan:node:9f8e7d6c",
    agent: "laptop",
    ok: false,
    reason: "node_unreachable",
    agent_id: "a1",
  });
  assert.ok(failed, "dispatch.remote rows must not be filtered out");
  assert.equal(failed.agent, "laptop");
  assert.equal(failed.failed, true);
  assert.equal(failed.isRollup, false);
  // The badge is node IDENTITY: the URN prefix is stripped before the
  // 8-char slice (the activity feed badge renders the same helper), so a
  // URN-shaped node never shows the constant "urn:kerv".
  assert.equal(failed.node, "9f8e7d6c");
  // No node on the event → empty badge, never "undefined".
  const noNode = ui.teleRow({
    kind: "dispatch.remote",
    ts: "2026-10-16T00:00:00Z",
    alias: "laptop",
    ok: true,
  });
  assert.ok(noNode);
  assert.equal(noNode.node, "");
  // Bare hex ids (the mailbox.* emitters strip the prefix Rust-side) pass
  // through the same slice unchanged.
  const hex = ui.teleRow({
    kind: "task.completed",
    ts: "2026-10-16T00:00:00Z",
    node: "9f8e7d6cabbab00ba",
    agent: "solo",
  });
  assert.ok(hex);
  assert.equal(hex.node, "9f8e7d6c");
});

test("nodeBadge strips the node URN prefix and slices identity", async () => {
  const ui = loadSmartUi();
  assert.equal(ui.nodeBadge("urn:kervan:node:9f8e7d6cabbab00ba"), "9f8e7d6c");
  assert.equal(ui.nodeBadge("9f8e7d6cabbab00ba"), "9f8e7d6c");
  assert.equal(ui.nodeBadge(""), "");
  assert.equal(ui.nodeBadge(undefined), "");
  // Other URN namespaces are not node URNs — left alone (sliced only).
  assert.equal(ui.nodeBadge("urn:kervan:artifact:p:d.html"), "urn:kerv");
});

test("teleRow sums dispatch.remote burn extras only when present", async () => {
  const ui = loadSmartUi();
  // Planned mesh-emitter shape: tokens_in/tokens_out/tool_calls ride the
  // flat record (same key names as the per-agent task.completed extras).
  const full = ui.teleRow({
    kind: "dispatch.remote",
    ts: "2026-10-16T00:00:00Z",
    node: "urn:kervan:node:9f8e7d6c",
    alias: "laptop",
    ok: true,
    tokens_in: 60,
    tokens_out: 40,
    cost_usd: 0.02,
    duration_ms: 1500,
    tool_calls: 7,
  });
  assert.ok(full);
  assert.equal(full.tokens, 100); // in/out split sums into the token bar
  assert.equal(full.toolCalls, 7);
  assert.equal(full.agent, "laptop"); // success rows carry the flat alias
  assert.equal(full.failed, false);
  assert.equal(full.cost, 0.02);
  assert.equal(full.ms, 1500);
  // Today's live shape (ok/cost_usd/duration_ms only): degrade to no bar
  // and no tool chip — the row still renders.
  const bare = ui.teleRow({
    kind: "dispatch.remote",
    ts: "2026-10-16T00:00:00Z",
    node: "urn:kervan:node:9f8e7d6c",
    alias: "laptop",
    ok: true,
    cost_usd: 0.02,
    duration_ms: 1500,
  });
  assert.ok(bare);
  assert.equal(bare.tokens, 0);
  assert.equal(bare.toolCalls, null);
});

test("teleRow still drops non-usage kinds", async () => {
  const ui = loadSmartUi();
  assert.equal(
    ui.teleRow({ kind: "session.wake", ts: "2026-10-16T00:00:00Z" }),
    null,
  );
  assert.equal(
    ui.teleRow({ kind: "mailbox.delivered", ts: "2026-10-16T00:00:00Z" }),
    null,
  );
  // The fixture START marker carries no spend — only run.end rolls in.
  assert.equal(
    ui.teleRow({ kind: "fixture.run.start", ts: "2026-10-16T00:00:00Z" }),
    null,
  );
  assert.equal(ui.teleRow(null), null);
});

// ── #162 item 7: fixture.run.end spend rolls into its own group ──
// Scheduled fixture spend (tokens_used / cost_usd / duration_ms) used to
// be invisible: the panel filtered kind === "task.completed" (plus the
// #161 dispatch.remote rows). Fixture runs are their own spend GROUP —
// separate totals, never mixed into the agent task rollups. Wire shape
// mirrors engine/fixture/engine/mod.rs: ok / tokens_used / cost_usd /
// duration_ms / summary merged flat, fixture id inside the reason text.

const fixtureRun = (extra: object = {}) => ({
  kind: "fixture.run.end",
  ts: "2026-10-16T00:00:00Z",
  reason: "fixture 'inbox-duty' run inbox-duty:1760000000:3",
  correlation_id: "trig:mailbox.delivered:1",
  ok: true,
  tokens_used: 420,
  cost_usd: 0.0073,
  duration_ms: 9100,
  summary: "triaged 4 messages",
  ...extra,
});

test("teleRow maps fixture.run.end spend as a fixture row, never a task row", async () => {
  const ui = loadSmartUi();
  const row = ui.teleRow(fixtureRun());
  assert.ok(row, "fixture.run.end must render in the panel");
  assert.equal(row.isFixture, true);
  // Not a rollup: the run counter counts team rollups only, so fixture
  // spend can never inflate the task-run numbers.
  assert.equal(row.isRollup, false);
  // The fixture id is parsed out of the reason text.
  assert.equal(row.agent, "inbox-duty");
  // tokens_used is the fixture burn — not the in/out split, not `tokens`.
  assert.equal(row.tokens, 420);
  assert.equal(row.cost, 0.0073);
  assert.equal(row.ms, 9100);
  assert.equal(row.failed, false);
  assert.equal(row.summary, "triaged 4 messages");
  // ok:false → failure state like every other row.
  assert.equal(ui.teleRow(fixtureRun({ ok: false }))?.failed, true);
  // Unparseable/absent reason degrades to a generic label.
  assert.equal(ui.teleRow(fixtureRun({ reason: null }))?.agent, "fixture");
  assert.equal(ui.teleRow(fixtureRun({ reason: undefined }))?.agent, "fixture");
});

test("teleGroup keeps fixture rows out of the task groups", async () => {
  const ui = loadSmartUi();
  // Newest first: a fixture end, THEN a rollup with agents_detail, then
  // the rollup's own agent line. The fixture sits between them — it must
  // not be swallowed as a rollup child, and the agent line must still be
  // claimed (deduped) by the rollup.
  const detail = [
    { agent: "a1", status: "completed", tokens: 100, cost_usd: 0.1 },
  ];
  const evs = [
    ui.teleRow(fixtureRun()),
    ui.teleRow(rollup(detail)),
    ui.teleRow(agentLine("a1", 60, 40)),
  ].filter((r): r is TeleRow => r !== null);
  const groups = ui.teleGroup(evs);
  assert.deepEqual(
    groups.map((g) => [g.kind, g.row.agent]),
    [
      ["rollup", "team-rollup"],
      ["agent", "a1"], // detail child still claimed
    ],
  );
  assert.ok(groups.every((g) => g.row.isFixture !== true));
  // …and a fixture between standalone lines must not absorb them either.
  const loose = [
    ui.teleRow(agentLine("b1", 70, 30)),
    ui.teleRow(fixtureRun()),
    ui.teleRow(agentLine("a2", 30, 20)),
  ].filter((r): r is TeleRow => r !== null);
  assert.deepEqual(
    ui.teleGroup(loose).map((g) => g.row.agent),
    ["b1", "a2"],
  );
});

test("teleRow exposes the fixture run id the wrapper team is keyed on", async () => {
  const ui = loadSmartUi();
  assert.equal(ui.teleRow(fixtureRun())?.runId, "inbox-duty:1760000000:3");
  // Unparseable/absent reason → empty, never the fixture label.
  assert.equal(ui.teleRow(fixtureRun({ reason: null }))?.runId, "");
  // Task rows carry no run id at all.
  assert.equal(ui.teleRow(agentLine("a1", 1, 1))?.runId, "");
});

test("teleGroup folds a fixture wrapper team out of the task groups", async () => {
  const ui = loadSmartUi();
  // The fixture dispatcher executes each run as a ONE-agent AgentTeam whose
  // agent id IS the run id, so one run reaches the feed three times: the
  // fixture end, the wrapper team's rollup, and that agent's own line. Only
  // the fixture group may report the spend — the other two must vanish
  // instead of posing as a task team (and inflating the run chip).
  const runId = "inbox-duty:1760000000:3";
  const wrapper = [
    { agent: runId, status: "completed", tokens: 420, cost_usd: 0.0073 },
  ];
  const evs = [
    ui.teleRow(fixtureRun()),
    ui.teleRow(rollup(wrapper, { team_id: "team-fixture", cost_usd: 0.0073 })),
    ui.teleRow(agentLine(runId, 320, 100, { cost_usd: 0.0073 })),
  ].filter((r): r is TeleRow => r !== null);
  assert.deepEqual(ui.teleGroup(evs), []);
});

test("teleGroup drops a fixture run's agent line when no rollup exists", async () => {
  const ui = loadSmartUi();
  // teams.telemetry_emit off ⇒ no wrapper rollup, but the agent line still
  // lands. The fixture group is still the single representation.
  const runId = "inbox-duty:1760000000:3";
  const evs = [
    ui.teleRow(fixtureRun()),
    ui.teleRow(agentLine(runId, 320, 100)),
  ].filter((r): r is TeleRow => r !== null);
  assert.deepEqual(ui.teleGroup(evs), []);
});

test("teleGroup keeps an unrelated older line beside a fixture wrapper rollup", async () => {
  const ui = loadSmartUi();
  const runId = "inbox-duty:1760000000:3";
  const wrapper = [
    { agent: runId, status: "completed", tokens: 420, cost_usd: 0.0073 },
  ];
  const evs = [
    ui.teleRow(fixtureRun()),
    ui.teleRow(rollup(wrapper, { team_id: "team-fixture" })),
    ui.teleRow(agentLine("in-flight", 70, 30)),
  ].filter((r): r is TeleRow => r !== null);
  assert.deepEqual(
    ui.teleGroup(evs).map((g) => [g.kind, g.row.agent]),
    [["agent", "in-flight"]],
  );
});

test("teleGroup folds across interleaved foreign lines (no adjacency assumed)", async () => {
  const ui = loadSmartUi();
  // Oldest first, as the feed is: the run's agent line, then somebody else's
  // line, then the wrapper rollup, then the run end. The fold matches on ids,
  // never on "the next row", so the foreign line must survive untouched and
  // the two fixture-side copies must still vanish.
  const runId = "inbox-duty:1760000000:3";
  const wrapper = [
    { agent: runId, status: "completed", tokens: 420, cost_usd: 0.0073 },
  ];
  const evs = [
    ui.teleRow(agentLine(runId, 320, 100, { cost_usd: 0.0073 })),
    ui.teleRow(agentLine("someone-else", 40, 10)),
    ui.teleRow(rollup(wrapper, { team_id: "team-fixture" })),
    ui.teleRow(fixtureRun()),
  ].filter((r): r is TeleRow => r !== null);
  assert.deepEqual(
    ui.teleGroup(evs).map((g) => [g.kind, g.row.agent]),
    [["agent", "someone-else"]],
  );
});

test("teleGroup never folds a rollup with no children or no detail", async () => {
  const ui = loadSmartUi();
  // `[].every(...)` is true: without the length guard an empty-agents rollup
  // (aborted run, nothing spawned) would be mistaken for a fixture wrapper
  // and silently disappear, deflating the run chip. A rollup that carries no
  // agents_detail at all must survive the same way.
  const evs = [
    ui.teleRow(rollup([], { team_id: "team-empty" })),
    ui.teleRow(rollup(null, { team_id: "team-legacy" })),
    ui.teleRow(fixtureRun()),
  ].filter((r): r is TeleRow => r !== null);
  assert.deepEqual(
    ui.teleGroup(evs).map((g) => [g.kind, g.row.agent]),
    [
      ["rollup", "team-rollup"],
      ["rollup", "team-rollup"],
    ],
  );
});

test("teleGroup keeps a node-badged line even when its agent is a run id", async () => {
  const ui = loadSmartUi();
  // A node badge means "attributed to a peer, not this node" — the emitter
  // sets it on dispatch.remote / mailbox lines, never on task.completed. A
  // future remote fixture executor could produce exactly this shape, so the
  // fold must leave such a row alone instead of trusting the agent string.
  const runId = "inbox-duty:1760000000:3";
  const remote = ui.teleRow({
    kind: "task.completed",
    ts: "2026-10-16T00:00:01Z",
    agent: runId,
    node: "peer-01",
    extras: { tokens: 12, cost_usd: 0.001 },
  });
  const evs = [remote, ui.teleRow(fixtureRun())].filter(
    (r): r is TeleRow => r !== null,
  );
  assert.notEqual(evs[0].node, "");
  assert.deepEqual(
    ui.teleGroup(evs).map((g) => [g.kind, g.row.node]),
    [["agent", evs[0].node]],
  );
});

test("the runs chip counts grouped rollups, never folded wrapper teams", async () => {
  const ui = loadSmartUi();
  // The chip is the panel's "N runs" claim (docs/SMARTUI.md, INTERNALS.md).
  // It must count the grouped headers teleGroup actually draws, so a fixture
  // wrapper team — folded into the fixture group — is not a task run, while
  // per-agent child lines are not runs on their own.
  const runId = "inbox-duty:1760000000:3";
  const wrapper = [
    { agent: runId, status: "completed", tokens: 420, cost_usd: 0.0073 },
  ];
  const realTeam = [{ agent: "a1", status: "completed", tokens: 10 }];
  const evs = [
    ui.teleRow(rollup(realTeam, { team_id: "team-real" })),
    ui.teleRow(agentLine("a1", 6, 4)),
    ui.teleRow(rollup(wrapper, { team_id: "team-fixture" })),
    ui.teleRow(agentLine(runId, 320, 100)),
    ui.teleRow(fixtureRun()),
  ].filter((r): r is TeleRow => r !== null);
  const groups = ui.teleGroup(evs);
  // One real task team; the two wrapper-side copies are gone.
  assert.equal(ui.teleRunCount(groups), 1);
  // The raw-line count would have said 2 — that is the bug the chip had.
  assert.equal(evs.filter((r) => r.isRollup).length, 2);
  // And it counts rollups, not merely group entries: the agent-only slice of
  // the same window is 0 runs even though it is non-empty.
  assert.equal(ui.teleRunCount(groups.filter((g) => g.kind === "agent")), 0);
  // Defensive: a non-array argument cannot throw a render loop down.
  assert.equal(ui.teleRunCount(null), 0);
});

test("teleFixtureTotals sums the fixture group separately from task runs", async () => {
  const ui = loadSmartUi();
  const f1 = ui.teleRow(fixtureRun());
  const f2 = ui.teleRow(
    fixtureRun({ tokens_used: 80, cost_usd: 0.0027, ok: false }),
  );
  assert.ok(f1 && f2);
  const totals = ui.teleFixtureTotals([f1, f2]);
  assert.equal(totals.runs, 2);
  assert.equal(totals.tokens, 500);
  assert.ok(Math.abs(totals.cost - 0.01) < 1e-9);
  // Degenerate input degrades honestly.
  assert.deepEqual(ui.teleFixtureTotals([]), { runs: 0, tokens: 0, cost: 0 });
});

test("teleFixtureGroup pins header-first and the run-row cap (#182)", async () => {
  const ui = loadSmartUi();
  const rows = Array.from({ length: 30 }, (_, i) =>
    ui.teleRow(fixtureRun({ correlation_id: "trig:mailbox.delivered:" + i })),
  ).filter((r): r is TeleRow => r !== null);
  const cap = 8;
  const group = ui.teleFixtureGroup(rows, 100, cap);
  // The off-by-one the extraction pins: the totals header must exist and
  // lead the group while the run rows are capped — slicing AFTER the
  // unshift would cost one run its slot exactly at the cap.
  assert.ok(group.header, "the totals header must exist for a non-empty group");
  assert.equal(group.rows.length, cap, "run rows are capped at `cap`");
  // …and the totals span ALL rows in view, capped or not.
  const totals = ui.teleFixtureTotals(rows);
  assert.equal(totals.runs, 30);
  // Empty view → no group at all.
  assert.deepEqual(ui.teleFixtureGroup([], 100, cap), {
    header: null,
    rows: [],
  });
});

test("mergeFeedRows keeps the telemetry window across a rotation (#182)", async () => {
  const ui = loadSmartUi();
  // The telemetry panel adopts the feed's rotation merge (issue #182):
  // after the 1 MB rollover the watcher serves only the fresh file, and
  // the union with the previous window must dedupe the overlap and cap at
  // the telemetry window (TELEMETRY_MAX_ROWS = 200) — task/fixture spend
  // history survives the rollover instead of resetting.
  const ev = (n: number, kind = "task.completed") => ({
    ts: "2026-10-16T00:00:" + String(n).padStart(2, "0") + "Z",
    kind,
    correlation_id: "r" + n,
  });
  const before = [ev(1), ev(2), ev(3)];
  const after = [ev(3), ev(4)]; // 3 straddles the rollover
  const merged = ui.mergeFeedRows(before, after, 200) as Array<{
    correlation_id: string;
  }>;
  assert.deepEqual(
    merged.map((e) => e.correlation_id),
    ["r1", "r2", "r3", "r4"],
  );
  // The cap holds for a telemetry-sized window.
  const flood = Array.from({ length: 250 }, (_, i) => ev(i + 10));
  assert.equal(ui.mergeFeedRows(before, flood, 200).length, 200);
});

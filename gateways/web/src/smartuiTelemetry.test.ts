// SmartUI telemetry-model tests (24C). Statically imports the browser IIFE
// public/smartui.js (see smartuiTestSetup.ts for the stub ordering) and
// exercises the pure helpers exported on window.SmartUI: teleRow (field
// mapping) and teleGroup (newest-first grouping). These pin the three
// grouping bugs the PR review caught: detail-child tokens must come from
// the flat `tokens` field, in-flight standalone lines must not be swallowed
// by a rollup with agents_detail, and the no-detail fallback must attach
// the standalone lines OLDER than a rollup (the ones after it in the
// newest-first list), never the newer ones. Also pins failed-state
// propagation (ok:false / status:"failed") and the telemetryBar clamps.
import { test } from "node:test";
import assert from "node:assert/strict";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

interface TeleRow {
  ts: unknown;
  agent: string;
  isRollup: boolean;
  detail: unknown[] | null;
  tokens: number;
  failed: boolean;
  cost: number;
  ms: number;
  turns: number;
  success: unknown;
  agents: number;
}

interface TeleApi {
  telemetryBar: (tokens: number, max: number) => number;
  teleRow: (ev: unknown) => TeleRow | null;
  teleGroup: (
    evs: TeleRow[],
  ) => { kind: "rollup" | "agent"; row: TeleRow }[];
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

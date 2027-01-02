import { describe, expect, it } from "vitest";
import {
  teleCost,
  teleDuration,
  teleRow,
  teleTime,
  teleTrunc,
  telemetryBar,
} from "./telemetry";
import { teleFixtureTotals, teleGroup, teleRunCount } from "./telemetryGroup";
import { teleExportRow, teleExportRows } from "./telemetryExport";
import type { FeedEvent } from "./types";

const ev = (over: Partial<FeedEvent>): FeedEvent => ({ ...over });

describe("formatters", () => {
  it("scales token bars with a 2% floor and 100% ceiling", () => {
    expect(telemetryBar(0, 100)).toBe(0);
    expect(telemetryBar(50, 100)).toBe(50);
    expect(telemetryBar(1, 1000)).toBe(2);
    expect(telemetryBar(200, 100)).toBe(100);
    expect(telemetryBar(10, 0)).toBe(0);
  });

  it("formats cost, duration, ids and times", () => {
    expect(teleCost(1.5)).toBe("$1.5000");
    expect(teleCost("junk")).toBe("$0.0000");
    expect(teleDuration(500)).toBe("500ms");
    expect(teleDuration(1500)).toBe("1.5s");
    expect(teleDuration(90_000)).toBe("1m30s");
    expect(teleDuration(-1)).toBe("—");
    expect(teleTrunc("a".repeat(30))).toHaveLength(24);
    expect(teleTrunc("short")).toBe("short");
    expect(teleTime("junk")).toBe("junk");
    expect(teleTime("2026-01-01T10:20:30")).toMatch(/^\d{2}:\d{2}:\d{2}$/);
  });
});

describe("teleRow", () => {
  it("normalises a standalone per-agent line (flat extras)", () => {
    const r = teleRow(
      ev({
        kind: "task.completed",
        agent: "worker",
        tokens_in: 100,
        tokens_out: 50,
        cost_usd: 0.25,
        duration_ms: 1200,
        turns: 3,
        model: "m1",
        ok: true,
      }),
    );
    expect(r?.isRollup).toBe(false);
    expect(r?.tokens).toBe(150);
    expect(r?.tokensKnown).toBe(true);
    expect(r?.failed).toBe(false);
    expect(r?.toolCalls).toBeNull();
  });

  it("marks missing counts unknown instead of inventing zeros", () => {
    const r = teleRow(ev({ kind: "task.completed", agent: "w" }));
    expect(r?.tokens).toBe(0);
    expect(r?.tokensKnown).toBe(false);
  });

  it("fails on ok:false and on status failed", () => {
    expect(teleRow(ev({ kind: "task.completed", ok: false }))?.failed).toBe(
      true,
    );
    expect(
      teleRow(ev({ kind: "task.completed", status: "failed" }))?.failed,
    ).toBe(true);
  });

  it("normalises a team rollup over tokens_total", () => {
    const r = teleRow(
      ev({
        kind: "task.completed",
        agent: "team-rollup",
        rollup: true,
        tokens_total: 900,
        agents: 2,
        success: true,
      }),
    );
    expect(r?.isRollup).toBe(true);
    expect(r?.tokens).toBe(900);
    expect(r?.tokensKnown).toBe(true);
    expect(r?.agents).toBe(2);
  });

  it("reads dispatch.remote node badges and burn extras only when present", () => {
    const bare = teleRow(
      ev({ kind: "dispatch.remote", node: "urn:kervan:node:abcdef123456" }),
    );
    expect(bare?.node).toBe("abcdef12");
    expect(bare?.toolCalls).toBeNull();
    const rich = teleRow(ev({ kind: "dispatch.remote", tool_calls: 7 }));
    expect(rich?.toolCalls).toBe(7);
  });

  it("parses fixture.run.end ids out of the reason", () => {
    const r = teleRow(
      ev({
        kind: "fixture.run.end",
        reason: "fixture 'myfx' run run-123",
        tokens_used: 42,
        cost_usd: 0.1,
        duration_ms: 500,
        ok: true,
        summary: "passed",
      }),
    );
    expect(r?.isFixture).toBe(true);
    expect(r?.agent).toBe("myfx");
    expect(r?.runId).toBe("run-123");
    expect(r?.tokens).toBe(42);
    expect(r?.summary).toBe("passed");
  });

  it("returns null for unrelated kinds and non-objects", () => {
    expect(teleRow(ev({ kind: "mailbox.delivered" }))).toBeNull();
    expect(teleRow(null)).toBeNull();
  });
});

describe("teleGroup", () => {
  const agentRow = (agent: string, extra: Partial<FeedEvent> = {}) =>
    teleRow(ev({ kind: "task.completed", agent, ...extra }))!;

  it("synthesises detail children and skips same-agent duplicates", () => {
    const rollup = teleRow(
      ev({
        kind: "task.completed",
        agent: "team-rollup",
        rollup: true,
        tokens_total: 300,
        agents_detail: [
          { agent: "a1", tokens: 100 },
          { agent: "a2", tokens: 200 },
        ],
      }),
    )!;
    const dupA1 = agentRow("a1");
    const groups = teleGroup([rollup, dupA1]);
    expect(groups.map((g) => g.kind)).toEqual(["rollup", "agent", "agent"]);
    expect(groups[1].row.agent).toBe("a1");
    expect(groups[1].row.tokens).toBe(100);
    expect(groups[2].row.agent).toBe("a2");
  });

  it("falls back to claiming following standalone lines without detail", () => {
    const rollup = teleRow(
      ev({ kind: "task.completed", agent: "team-rollup", rollup: true }),
    )!;
    const child = agentRow("solo");
    const groups = teleGroup([rollup, child]);
    expect(groups.map((g) => g.kind)).toEqual(["rollup", "agent"]);
    expect(teleRunCount(groups)).toBe(1);
  });

  it("renders in-flight lines newer than every rollup bare", () => {
    const inflight = agentRow("newbie");
    const rollup = teleRow(
      ev({ kind: "task.completed", agent: "team-rollup", rollup: true }),
    )!;
    const groups = teleGroup([inflight, rollup]);
    expect(groups.map((g) => [g.kind, g.row.agent])).toEqual([
      ["agent", "newbie"],
      ["rollup", "team-rollup"],
    ]);
  });

  it("folds a fixture run's task-side copies out of the grouping", () => {
    const fx = teleRow(
      ev({
        kind: "fixture.run.end",
        reason: "fixture 'fx' run run-9",
        tokens_used: 10,
      }),
    )!;
    const agentCopy = agentRow("run-9");
    const wrapper = teleRow(
      ev({
        kind: "task.completed",
        agent: "team-rollup",
        rollup: true,
        agents_detail: [{ agent: "run-9", tokens: 10 }],
      }),
    )!;
    const peerSameId = teleRow(
      ev({ kind: "dispatch.remote", agent: "run-9", node: "node1234abcd" }),
    )!;
    const groups = teleGroup([peerSameId, wrapper, agentCopy, fx]);
    // Fixture row skipped here; wrapper rollup folded; agent copy folded;
    // node-badged peer line survives.
    expect(groups.map((g) => g.row.agent)).toEqual(["run-9"]);
    expect(groups[0].row.node).toBe("node1234");
    expect(teleRunCount(groups)).toBe(0);
  });
});

describe("fixture totals + export rows", () => {
  it("sums fixture spend over the rows in view", () => {
    const fx = (tokens: number, cost: number) =>
      teleRow(
        ev({
          kind: "fixture.run.end",
          tokens_used: tokens,
          cost_usd: cost,
        }),
      )!;
    expect(teleFixtureTotals([fx(10, 0.5), fx(20, 0.25)])).toEqual({
      runs: 2,
      tokens: 30,
      cost: 0.75,
    });
  });

  it("leaves unknown token counts empty in export rows", () => {
    const r = teleRow(ev({ kind: "task.completed", agent: "w" }))!;
    const row = teleExportRow(r);
    expect(row[4]).toBe(""); // Tokens
    expect(row[5]).toBe(""); // Cost USD (never sent)
    expect(row[2]).toBe("agent");
  });

  it("exports grouped order with fixtures last and a hidden marker", () => {
    const rollup = teleRow(
      ev({
        kind: "task.completed",
        agent: "team-rollup",
        rollup: true,
        tokens_total: 300,
        cost_usd: 1,
        agents_detail: [{ agent: "a1", tokens: 100, cost_usd: 0.4 }],
      }),
    )!;
    const fx = teleRow(
      ev({ kind: "fixture.run.end", tokens_used: 5, cost_usd: 0.1 }),
    )!;
    const rows = teleExportRows([rollup, fx], 1);
    // Cap 1 hides one grouped row → marker row appended after fixtures.
    expect(rows.map((r) => r[2])).toEqual([
      "rollup",
      "agent",
      "fixture",
      "hidden",
    ]);
    const uncapped = teleExportRows([rollup, fx], 10);
    expect(uncapped.map((r) => r[2])).toEqual(["rollup", "agent", "fixture"]);
    const many = Array.from(
      { length: 5 },
      (_, i) => teleRow(ev({ kind: "task.completed", agent: "w" + i }))!,
    );
    const withMarker = teleExportRows(many, 2);
    expect(withMarker[withMarker.length - 1][2]).toBe("hidden");
    expect(withMarker[withMarker.length - 1][10]).toContain("rows hidden");
  });
});

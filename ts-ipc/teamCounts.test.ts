import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { teamProgressCounts } from "./protocol/teamCounts.js";
import type { TeamListItem } from "./protocol/payloads.js";

describe("teamProgressCounts (teamList field-drift guard)", () => {
  test("derives completed/failed/total from a real AgentTeam roster", () => {
    const counts = teamProgressCounts([
      { id: "a", name: "recon", status: "completed" },
      { id: "b", name: "scan", status: "completed" },
      { id: "c", name: "report", status: "failed" },
      { id: "d", name: "wait", status: "running" },
    ]);
    assert.deepEqual(counts, { total: 4, completed: 2, failed: 1 });
  });

  test("agents omitted by the daemon yield zeros, not a crash", () => {
    assert.deepEqual(teamProgressCounts(undefined), {
      total: 0,
      completed: 0,
      failed: 0,
    });
    assert.deepEqual(teamProgressCounts([]), {
      total: 0,
      completed: 0,
      failed: 0,
    });
  });

  test("TeamListItem carries no phantom *_agents counters", () => {
    // Regression for the "undefined/undefined" /team list rendering: the
    // wire type must not advertise fields the Rust AgentTeam never sends
    // (completed_agents/total_agents/failed_agents). A wire-shaped payload
    // with only the roster must render real counts.
    const team = {
      id: "team-1",
      task: "t",
      mode: "parallel",
      status: "completed",
      agents: [
        { id: "a", name: "x", status: "completed" },
        { id: "b", name: "y", status: "completed" },
      ],
      created_at: "2026-11-12T00:00:00Z",
      total_tokens: 10,
      total_cost_usd: 0.001,
    } satisfies TeamListItem;
    assert.equal("completed_agents" in team, false);
    assert.equal("total_agents" in team, false);
    const counts = teamProgressCounts(team.agents);
    assert.equal(`${counts.completed}/${counts.total}`, "2/2");
  });
});

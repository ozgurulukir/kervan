import { describe, expect, it } from "vitest";
import {
  applyTeamEvent,
  generateTeamMermaid,
  pickTeam,
  teamStatusOf,
} from "./teamGraph";

const TEAM = {
  status: "running",
  agents: [
    { id: "a1", name: "One", status: "completed", dependencies: [] },
    { id: "a2", name: "Two", dependencies: ["a1"] },
  ],
};

describe("generateTeamMermaid", () => {
  it("renders the empty placeholder without agents", () => {
    expect(generateTeamMermaid(null)).toContain("No active team");
    expect(generateTeamMermaid({ agents: [] })).toContain("No active team");
  });

  it("overlays live statuses and degrades unknown ones to pending", () => {
    const code = generateTeamMermaid(TEAM, { a2: "running", a1: "bogus" });
    expect(code).toContain(":::status_pending"); // a1 bogus -> pending
    expect(code).toContain(":::status_running"); // a2 live
    expect(code).toContain("-->"); // dependency edge a1 -> a2
    expect(code).not.toContain("status_bogus");
  });

  it("uses declared statuses when no live overlay exists", () => {
    expect(teamStatusOf(TEAM.agents[0] as never, {})).toBe("completed");
    expect(teamStatusOf({ id: "x" }, {})).toBe("pending");
  });
});

describe("pickTeam", () => {
  it("prefers an explicit team, then a running one, then the head", () => {
    expect(pickTeam({ team: TEAM })?.agents).toHaveLength(2);
    const running = { status: "running", agents: [{ id: "r" }] };
    const done = { status: "completed", agents: [{ id: "d" }] };
    expect(pickTeam({ teams: [done, running] })?.agents?.[0]?.id).toBe("r");
    expect(pickTeam({ teams: [done] })?.agents?.[0]?.id).toBe("d");
  });

  it("returns null for empty or malformed replies", () => {
    expect(pickTeam(null)).toBeNull();
    expect(pickTeam({ teams: [] })).toBeNull();
    expect(pickTeam({ team: { agents: [] } })).toBeNull();
  });
});

describe("applyTeamEvent", () => {
  it("folds started/wave/progress/completed into the status map", () => {
    const started = applyTeamEvent({ a1: "failed" }, "team/started", {});
    expect(started).toEqual({
      statuses: {},
      badge: "Running",
      badgeActive: true,
    });
    const wave = applyTeamEvent(started.statuses, "team/wave_started", {
      agent_ids: ["a1", "a2"],
    });
    expect(wave.statuses).toEqual({ a1: "running", a2: "running" });
    const done = applyTeamEvent(wave.statuses, "team/agent_completed", {
      agent_id: "a1",
      success: false,
    });
    expect(done.statuses.a1).toBe("failed");
    const progress = applyTeamEvent(done.statuses, "team/agent_progress", {
      agent_id: "a2",
    });
    expect(progress.statuses.a2).toBe("running");
    const finished = applyTeamEvent(progress.statuses, "team/completed", {
      success: true,
    });
    expect(finished.badge).toBe("Completed");
  });

  it("ignores unknown methods without mutating the input", () => {
    const before = { a1: "running" };
    const effect = applyTeamEvent(before, "team/unknown", { agent_id: "a2" });
    expect(effect.statuses).toEqual(before);
    expect(effect.statuses).not.toBe(before);
    expect(effect.badge).toBeNull();
  });
});

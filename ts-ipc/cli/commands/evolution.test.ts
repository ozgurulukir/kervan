import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { parseEvolutionArgs } from "./evolution.js";
import { formatEvolutionCandidates } from "./evolutionCandidates.js";

describe("parseEvolutionArgs candidates (#1053)", () => {
  it("parses bare candidates", () => {
    assert.deepEqual(parseEvolutionArgs("candidates"), { sub: "candidates" });
  });

  it("parses --limit N", () => {
    assert.deepEqual(parseEvolutionArgs("candidates --limit 5"), {
      sub: "candidates",
      limit: 5,
    });
  });

  it("rejects a missing or non-positive --limit", () => {
    for (const args of [
      "candidates --limit",
      "candidates --limit 0",
      "candidates --limit -3",
      "candidates --limit abc",
      // Trailing junk must not silently parse as a prefix (#1071).
      "candidates --limit 5abc",
      "candidates --limit 5.9",
    ]) {
      const parsed = parseEvolutionArgs(args);
      assert.equal(parsed.sub, "error", args);
    }
  });

  it("clamps an oversize --limit to the 200 store cap (#1071)", () => {
    assert.deepEqual(parseEvolutionArgs("candidates --limit 9999"), {
      sub: "candidates",
      limit: 200,
    });
    // Finite but beyond the safe-integer range: clamp, do not error.
    assert.deepEqual(
      parseEvolutionArgs("candidates --limit 100000000000000000000"),
      { sub: "candidates", limit: 200 },
    );
    assert.deepEqual(parseEvolutionArgs("candidates --limit=1e20"), {
      sub: "error",
      message: "candidates --limit needs a positive number",
    });
  });

  it("keeps unknown subcommands as errors, not stats", () => {
    const parsed = parseEvolutionArgs("canddiates");
    assert.equal(parsed.sub, "error");
  });

  it("supports --flag=value and rejects unknown flags (#1289)", () => {
    assert.deepEqual(parseEvolutionArgs("candidates --limit=7"), {
      sub: "candidates",
      limit: 7,
    });
    assert.deepEqual(parseEvolutionArgs("export --out=/tmp/t.jsonl"), {
      sub: "export",
      path: "/tmp/t.jsonl",
    });
    // Inline `=` values are explicit: accepted even when flag-like.
    assert.deepEqual(parseEvolutionArgs("export --out=-h"), {
      sub: "export",
      path: "-h",
    });
    for (const args of [
      "stats --jso",
      "stats --json=true",
      "candidates --lim 5",
      "candidates --limit=",
      "export --out --json",
      "export -h",
      "export --out /tmp/a --out --json",
      // Extra positionals/destinations must not silently last-win.
      "export --out /tmp/a /tmp/b",
      "export /tmp/a /tmp/b",
      "export --out /tmp/a --out /tmp/b",
    ]) {
      assert.equal(parseEvolutionArgs(args).sub, "error", args);
    }
  });
});

describe("formatEvolutionCandidates (#1053)", () => {
  it("renders name, created, and rating per candidate", () => {
    const text = formatEvolutionCandidates({
      success: true,
      total: 12,
      candidates: [
        {
          name: "deploy-flaky-fix",
          created_at: "2026-12-11T10:00:00Z",
          source_trajectory_id: "traj-1",
          rating: "good",
        },
        {
          name: "parser-retry",
          created_at: "2026-12-10T09:00:00Z",
          source_trajectory_id: "traj-2",
          rating: null,
        },
      ],
    });
    assert.match(text, /deploy-flaky-fix/);
    assert.match(text, /2026-12-11T10:00:00Z/);
    assert.match(text, /rating good/);
    assert.match(text, /rating unrated/);
    assert.match(text, /12 pending/);
  });

  it("renders an explicit empty state", () => {
    const text = formatEvolutionCandidates({
      success: true,
      total: 0,
      candidates: [],
    });
    assert.match(text, /No pending candidates/);
  });
});

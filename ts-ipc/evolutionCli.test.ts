/**
 * `/evolution` CLI surface (#382) — argument grammar, renderers and the
 * registry wiring. The aggregation itself is Rust-side
 * (`EvolutionEngine::trajectory_stats`), so these tests pin only the parts
 * this half owns: the words the operator sees and the RPCs that get called.
 */
import { describe, it } from "node:test";
import * as assert from "node:assert";

import {
  evolutionExport,
  evolutionStats,
  formatBytes,
  formatEvolutionStats,
  parseEvolutionArgs,
} from "./cli/commands/evolution.js";
import { allModularCommands } from "./cli/commands/index.js";
import { buildCommandTable } from "./cli/commandTable.js";
import type { EvolutionStatsResult } from "./protocol/payloads.js";

/** Colors are on whenever the runner is not a TTY-detected one. */
const ANSI = /\u001b\[[0-9;]*m/g;
const plain = (text: string): string => text.replace(ANSI, "");

function statsFixture(
  overrides: Partial<EvolutionStatsResult> = {},
): EvolutionStatsResult {
  return {
    success: true,
    total: 3,
    unparsable_lines: 0,
    by_outcome: { completed: 3 },
    by_agent_label: { "sub-agent:builder": 2, "sub-agent:reviewer": 1 },
    by_team_id: { "team-1": 3 },
    by_session_id: { "sess-1": 3 },
    rated: 1,
    rated_pct: 33.33333333333333,
    bytes_on_disk: 2048,
    oldest_timestamp: "2026-04-02T09:14:03+00:00",
    newest_timestamp: "2026-04-03T09:14:03+00:00",
    ...overrides,
  };
}

describe("/evolution argument grammar", () => {
  it("defaults to stats", () => {
    assert.deepEqual(parseEvolutionArgs(""), { sub: "stats", json: false });
    assert.deepEqual(parseEvolutionArgs("   "), {
      sub: "stats",
      json: false,
    });
  });

  it("parses stats --json", () => {
    assert.deepEqual(parseEvolutionArgs("stats --json"), {
      sub: "stats",
      json: true,
    });
  });

  it("parses export --out <path> and a positional path", () => {
    assert.deepEqual(parseEvolutionArgs("export --out /tmp/t.jsonl"), {
      sub: "export",
      path: "/tmp/t.jsonl",
    });
    assert.deepEqual(parseEvolutionArgs("export /tmp/t.jsonl"), {
      sub: "export",
      path: "/tmp/t.jsonl",
    });
    assert.deepEqual(parseEvolutionArgs("export -o /tmp/t.jsonl"), {
      sub: "export",
      path: "/tmp/t.jsonl",
    });
  });

  it("rejects export without a destination", () => {
    const parsed = parseEvolutionArgs("export");
    assert.equal(parsed.sub, "error");
    assert.match(
      (parsed as { message: string }).message,
      /needs a destination/,
    );
  });

  it("rejects an unknown subcommand instead of silently showing stats", () => {
    const parsed = parseEvolutionArgs("statsx");
    assert.equal(parsed.sub, "error");
    assert.match((parsed as { message: string }).message, /unknown subcommand/);
  });

  it("parses help", () => {
    assert.deepEqual(parseEvolutionArgs("help"), { sub: "help" });
    assert.deepEqual(parseEvolutionArgs("--help"), { sub: "help" });
  });
});

describe("/evolution renderers", () => {
  it("formatBytes scales through KiB/MiB", () => {
    assert.equal(formatBytes(0), "0 B");
    assert.equal(formatBytes(512), "512 B");
    assert.equal(formatBytes(2048), "2.0 KiB");
    assert.equal(formatBytes(3 * 1024 * 1024), "3.0 MiB");
  });

  it("renders an empty store as a sentence, not a zero table", () => {
    const out = plain(
      formatEvolutionStats(
        statsFixture({
          total: 0,
          rated: 0,
          rated_pct: 0,
          bytes_on_disk: 0,
          by_outcome: {},
          by_agent_label: {},
          by_team_id: {},
          by_session_id: {},
          oldest_timestamp: null,
          newest_timestamp: null,
        }),
      ),
    );
    assert.match(out, /No trajectories recorded yet/);
    assert.doesNotMatch(out, /By team/);
  });

  it("renders the attribution breakdown and the unattributed backlog", () => {
    const out = plain(formatEvolutionStats(statsFixture()));
    assert.match(out, /Records:\s+3/);
    assert.match(out, /sub-agent:builder 2, sub-agent:reviewer 1/);
    assert.match(out, /team-1 3/);
    assert.match(out, /sess-1 3/);
    assert.match(out, /attributed 3\/3/);
  });

  it("reports the pre-#382 backlog when a record carries no session", () => {
    const out = plain(
      formatEvolutionStats(
        statsFixture({
          total: 3,
          by_session_id: { "sess-1": 2 },
        }),
      ),
    );
    assert.match(out, /unattributed 1 \(pre-#382 records\)/);
  });

  it("surfaces unparsable lines instead of hiding them", () => {
    const out = plain(
      formatEvolutionStats(statsFixture({ unparsable_lines: 2 })),
    );
    assert.match(out, /2 line\(s\) skipped/);
  });
});

describe("/evolution RPC wiring", () => {
  it("evolutionStats calls evolution.stats and renders the table", async () => {
    const calls: string[] = [];
    const rpc = {
      async request<T>(method: string): Promise<T> {
        calls.push(method);
        if (method === "telemetryStats") {
          return {
            promise_nudges_by_trigger: { mid_task_pending: 2, error: 1 },
            promise_nudge_retry_tool_calls: 1,
          } as unknown as T;
        }
        return statsFixture() as unknown as T;
      },
    };
    const out = await evolutionStats(rpc);
    assert.deepEqual(calls, ["evolution.stats", "telemetryStats"]);
    assert.match(plain(out), /Trajectory Attribution/);
    // Promise-guard measurement rides along (#1058 acceptance 3).
    assert.match(plain(out), /Promise Nudges: 3/);
    assert.match(plain(out), /mid_task_pending 2/);
    assert.match(plain(out), /Nudge Retry Tool: 1 \(33\.3%\)/);
  });

  it("evolutionStats omits the nudge block when telemetryStats fails", async () => {
    const rpc = {
      async request<T>(method: string): Promise<T> {
        if (method === "telemetryStats") {
          throw new Error("telemetry unavailable");
        }
        return statsFixture() as unknown as T;
      },
    };
    const out = await evolutionStats(rpc);
    assert.match(plain(out), /Trajectory Attribution/);
    assert.doesNotMatch(plain(out), /Promise Nudges/);
  });

  it("evolutionStats --json returns the raw wire payload", async () => {
    const rpc = {
      async request<T>(): Promise<T> {
        return statsFixture() as unknown as T;
      },
    };
    const out = await evolutionStats(rpc, { json: true });
    const parsed = JSON.parse(out);
    assert.equal(parsed.total, 3);
    assert.equal(parsed.by_agent_label["sub-agent:builder"], 2);
  });

  it("evolutionExport posts the path to evolution.export", async () => {
    const seen: Array<{ method: string; params: unknown }> = [];
    const rpc = {
      async request<T>(method: string, params?: unknown): Promise<T> {
        seen.push({ method, params });
        return {
          success: true,
          path: "/tmp/training.jsonl",
          rows: 7,
          rated_rows: 4,
        } as unknown as T;
      },
    };
    const out = await evolutionExport(rpc, "/tmp/training.jsonl");
    assert.deepEqual(seen, [
      { method: "evolution.export", params: { path: "/tmp/training.jsonl" } },
    ]);
    assert.match(out, /Exported training data/);
    assert.match(out, /7/);
    assert.match(out, /4 rated/);
  });
});

describe("/evolution registry wiring", () => {
  it("/evolution is a modular CLI command", () => {
    const names = allModularCommands.map((c) => c.name);
    assert.ok(
      names.includes("/evolution"),
      "/evolution must be dispatched by allModularCommands",
    );
  });

  it("/evolution has a /help display row (drift guard)", () => {
    const table = buildCommandTable({
      voice: async () => {},
      help: async () => {},
    });
    const rows = table.filter((e) => e.names.includes("/evolution"));
    assert.equal(rows.length, 1);
    assert.equal(rows[0].section, "Session & Info");
  });
});

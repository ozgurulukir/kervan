import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { stripVTControlCharacters } from "node:util";
import {
  formatTelemetryEvents,
  formatTelemetryStats,
  formatTelemetryTrends,
  parseSinceFlag,
} from "./cli/commands/telemetryFmt.js";
import { parseTelemetryArgs } from "./cli/telemetryRunner.js";

const HERE = path.dirname(fileURLToPath(import.meta.url));

describe("telemetry CLI formatting and helpers", () => {
  it("parses relative duration, unix seconds, ISO dates, and rejects invalid --since", () => {
    const fixedNow = 1_700_000_000_000;
    assert.equal(parseSinceFlag("24h", fixedNow), 1_700_000_000 - 86_400);
    assert.equal(parseSinceFlag("7d", fixedNow), 1_700_000_000 - 7 * 86_400);
    assert.equal(parseSinceFlag("30m", fixedNow), 1_700_000_000 - 1_800);
    assert.equal(parseSinceFlag("1699990000", fixedNow), 1_699_990_000);
    assert.equal(
      parseSinceFlag("2026-01-15T00:00:00Z", fixedNow),
      Math.floor(Date.parse("2026-01-15T00:00:00Z") / 1000),
    );
    assert.equal(parseSinceFlag("not-a-date", fixedNow), null);
    assert.equal(parseSinceFlag("   ", fixedNow), null);
  });

  it("rejects unsafe durations, epochs, and pre-epoch dates", () => {
    const fixedNow = 1_700_000_000_000;
    assert.equal(parseSinceFlag("999999999999999d", fixedNow), null);
    assert.equal(parseSinceFlag("999999999999999999999999w", fixedNow), null);
    assert.equal(parseSinceFlag("9007199254740992", fixedNow), null);
    assert.equal(parseSinceFlag("1969-12-31T23:59:59Z", fixedNow), null);
    assert.equal(parseSinceFlag("0", fixedNow), 0);
  });

  it("formats telemetry stats including failed and aborted turn counts", () => {
    const output = stripVTControlCharacters(
      formatTelemetryStats({
        enabled: true,
        total_turns: 12,
        failed_turns: 2,
        aborted_turns: 1,
        total_tokens: 45_000,
        total_cost_usd: 0.1234,
        total_tools_called: 19,
        most_used_tool: "Bash",
        sessions_count: 3,
        files_modified: 4,
        avg_response_time_ms: 842.3,
        shell_usage: {
          programs: [{ program: "git", invocations: 7 }],
          shapes: [{ shape: "pipe", invocations: 3 }],
        },
        promise_nudges_by_trigger: { error: 1, mid_task_pending: 3 },
        promise_nudge_retry_tool_calls: 2,
        ttft_ms_p50: 120,
        ttft_ms_p90: 240,
        ttft_ms_p99: 300,
        ttft_sample_count: 5,
        policy_refusals: {
          total: 4,
          by_kind: [
            { kind: "blocked_command", refusals: 3 },
            { kind: "permission_denied", refusals: 1 },
          ],
          shapes: [{ shape: "pipe", refusals: 2 }],
        },
      }),
    );
    assert.match(output, /Policy Refusals: 4/);
    assert.match(output, /blocked_command 3/);
    assert.match(output, /permission_denied 1/);
    assert.match(output, /12 \(2 failed, 1 aborted\)/);
    assert.match(output, /45\.0K/);
    assert.match(output, /\$0\.1234/);
    assert.match(output, /Top Tool:\s+Bash/);
    assert.match(output, /Shell Usage \(lifetime\)/);
    assert.match(output, /git/);
    // Promise-guard measurement (#1058): counts by trigger + retry rate.
    assert.match(output, /Promise Nudges: 4/);
    assert.match(output, /mid_task_pending 3/);
    assert.match(output, /Nudge Retry Tool: 2 \(50\.0%\)/);
    // Per-turn TTFT percentiles (#1167).
    assert.match(output, /TTFT:\s+p50 120ms · p90 240ms · p99 300ms \(n=5\)/);
  });

  it("omits the shell usage section when shell_usage is absent", () => {
    const output = stripVTControlCharacters(
      formatTelemetryStats({
        enabled: true,
        total_turns: 0,
        total_tokens: 0,
        total_cost_usd: 0,
        total_tools_called: 0,
        most_used_tool: null,
        sessions_count: 0,
        files_modified: 0,
        avg_response_time_ms: 0,
      }),
    );
    assert.doesNotMatch(output, /Shell Usage/);
    // No firings recorded: the section still renders, as 0 (#1058).
    assert.match(output, /Promise Nudges: 0/);
    assert.match(output, /Nudge Retry Tool: 0 \(0\.0%\)/);
    assert.match(output, /Policy Refusals: 0/);
    assert.match(output, /TTFT:\s+n\/a/);
  });

  it("formats TTFT with partial percentiles and keeps event ttft/attempts suffixes", () => {
    const output = stripVTControlCharacters(
      formatTelemetryStats({
        ...baseStats,
        ttft_ms_p50: 80,
        ttft_ms_p90: null,
        ttft_ms_p99: 500,
      }),
    );
    assert.match(output, /TTFT:\s+p50 80ms · p90 n\/a · p99 500ms/);

    const events = stripVTControlCharacters(
      formatTelemetryEvents({
        events: [
          {
            id: 9,
            kind: "turn",
            timestamp: 1_700_000_100,
            session_id: "s1",
            model: "claude-sonnet",
            outcome: "completed",
            error_code: null,
            duration_ms: 900,
            tokens_in: 1,
            tokens_out: 2,
            cost_usd: 0,
            tool_name: null,
            tool_status: null,
            detail: null,
            first_token_ms: 95,
            attempts: 2,
          },
        ],
        next_cursor: null,
        has_more: false,
      }),
    );
    assert.match(events, /ttft=95ms/);
    assert.match(events, /attempts=2/);
  });

  it("formats empty and non-empty daily trends", () => {
    assert.match(
      stripVTControlCharacters(
        formatTelemetryTrends({ days: 7, count: 0, daily: [] }),
      ),
      /No telemetry data for the last 7 days/,
    );
    const nonEmpty = stripVTControlCharacters(
      formatTelemetryTrends({
        days: 7,
        count: 1,
        daily: [
          {
            date: "2026-12-01",
            turns: 5,
            tokens: 12_300,
            cost: 0.045,
            tools: 8,
            sessions: 2,
          },
        ],
      }),
    );
    assert.match(nonEmpty, /2026-12-01/);
    assert.match(nonEmpty, /12\.3K/);
  });

  it("formats turn and tool_health events with pagination cursor", () => {
    const empty = stripVTControlCharacters(
      formatTelemetryEvents({
        events: [],
        next_cursor: null,
        has_more: false,
      }),
    );
    assert.match(empty, /No telemetry events matching filter/);

    const formatted = stripVTControlCharacters(
      formatTelemetryEvents({
        events: [
          {
            id: 2,
            kind: "turn",
            timestamp: 1_700_000_100,
            session_id: "s1",
            outcome: "error",
            error_code: "provider_error",
            model: "claude-sonnet",
            tokens_in: 120,
            tokens_out: 30,
            cost_usd: 0.002,
            duration_ms: 450,
            tool_name: null,
            tool_status: null,
            detail: null,
            tool_calls: [
              {
                tool_name: "Bash",
                duration_ms: 210,
                success: false,
                permission_decision: "allowed",
              },
            ],
          },
          {
            id: 1,
            kind: "tool_health",
            timestamp: 1_700_000_050,
            session_id: null,
            model: null,
            outcome: null,
            error_code: null,
            duration_ms: null,
            tokens_in: null,
            tokens_out: null,
            cost_usd: null,
            tool_name: "Bash",
            tool_status: "Degraded",
            detail: "exit 1",
          },
        ],
        next_cursor: "1700000050:1:tool_health",
        has_more: true,
      }),
    );
    assert.match(formatted, /error \(provider_error\)/);
    assert.match(formatted, /tools=\[Bash\]/);
    assert.match(formatted, /\[tool_health\] Bash -> Degraded — exit 1/);
    assert.match(formatted, /Next cursor: 1700000050:1:tool_health/);
  });

  it("one-shot telemetry runner uses RecoveryRpc without calling initialize", () => {
    const src = fs.readFileSync(
      path.join(HERE, "cli", "telemetryRunner.ts"),
      "utf8",
    );
    assert.ok(!src.includes('"initialize"'));
    assert.ok(!src.includes("'initialize'"));
    assert.ok(src.includes('"telemetryEvents"'));
    assert.ok(src.includes('"telemetryStats"'));
  });

  it("parses flag-before-subcommand ordering and rejects invalid option values", () => {
    const parsed = parseTelemetryArgs(["--since", "24h", "stats", "--json"]);
    assert.equal(parsed.sub, "stats");
    assert.equal(parsed.asJson, true);
    assert.equal(typeof parsed.since, "number");

    assert.throws(
      () => parseTelemetryArgs(["trends", "--days", "0"]),
      /Invalid --days/,
    );
    assert.throws(
      () => parseTelemetryArgs(["events", "--count=-5"]),
      /Invalid --count/,
    );
    assert.throws(
      () => parseTelemetryArgs(["export", "--out"]),
      /Missing value for --out/,
    );
    assert.throws(
      () => parseTelemetryArgs(["events", "--limit", "10"]),
      /Unknown flag: '--limit'/,
    );
    assert.throws(
      () => parseTelemetryArgs(["stats", "--bogus"]),
      /Unknown flag: '--bogus'/,
    );
    assert.throws(
      () => parseTelemetryArgs(["--bogus", "stats"]),
      /Unknown flag: '--bogus'/,
    );
    assert.throws(
      () => parseTelemetryArgs(["stats", "extra"]),
      /Unexpected argument: 'extra'/,
    );
    assert.throws(
      () => parseTelemetryArgs(["events", "--cursor", "--json"]),
      /Missing value for --cursor/,
    );
    assert.throws(
      () => parseTelemetryArgs(["export", "--out", "--json"]),
      /Missing value for --out/,
    );
    assert.throws(
      () => parseTelemetryArgs(["trends", "--days", "9007199254740992"]),
      /Invalid --days/,
    );
    assert.equal(
      parseTelemetryArgs(["export", "--out=report.json"]).outPath,
      "report.json",
    );
  });

  const baseStats = {
    enabled: true,
    total_turns: 0,
    total_tokens: 0,
    total_cost_usd: 0,
    total_tools_called: 0,
    most_used_tool: null,
    sessions_count: 0,
    files_modified: 0,
    avg_response_time_ms: 0,
  };

  it("renders per-origin turns and tokens sorted, with a stable none line when empty", () => {
    const output = stripVTControlCharacters(
      formatTelemetryStats({
        ...baseStats,
        turns_by_origin: { team: 2, cron: 5 },
        tokens_by_origin: { wake: 900, cron: 12_345 },
      }),
    );
    assert.match(output, /Turns by Origin:/);
    assert.match(output, /cron 5 turns · 12345 tok/);
    assert.match(output, /team 2 turns · 0 tok/);
    assert.match(output, /wake 0 turns · 900 tok/);
    // Sorted union of both maps' keys, regardless of insertion order.
    const cronAt = output.indexOf("cron 5 turns");
    const teamAt = output.indexOf("team 2 turns");
    const wakeAt = output.indexOf("wake 0 turns");
    assert.ok(cronAt >= 0 && cronAt < teamAt && teamAt < wakeAt);

    for (const empty of [
      { ...baseStats },
      { ...baseStats, turns_by_origin: {}, tokens_by_origin: {} },
    ]) {
      assert.match(
        stripVTControlCharacters(formatTelemetryStats(empty)),
        /Turns by Origin: none/,
      );
    }
  });

  it("sanitizes hostile origin keys and event origins, omitting an empty-after-sanitize origin tag", () => {
    const evilCron = "cron\u001b]52;c;ZXQEVIL\u0007";
    const rawStats = formatTelemetryStats({
      ...baseStats,
      turns_by_origin: { [evilCron]: 5, "wa\u001b[999mke": 1 },
      tokens_by_origin: { [evilCron]: 42 },
    });
    // Raw output: the OSC-52 payload and the bogus CSI must not survive.
    assert.ok(!rawStats.includes("ZXQEVIL"));
    assert.ok(!rawStats.includes("\u001b]52"));
    assert.ok(!rawStats.includes("[999m"));
    const stats = stripVTControlCharacters(rawStats);
    assert.match(stats, /cron 5 turns · 42 tok/);
    assert.match(stats, /wake 1 turns · 0 tok/);

    const baseEvent = {
      id: 1,
      kind: "turn",
      timestamp: 1_700_000_100,
      session_id: "s1",
      model: null,
      outcome: "completed",
      error_code: null,
      duration_ms: 10,
      tokens_in: 1,
      tokens_out: 2,
      cost_usd: 0,
      tool_name: null,
      tool_status: null,
      detail: null,
    };
    const rawEvents = formatTelemetryEvents({
      events: [
        {
          ...baseEvent,
          id: 3,
          origin: "\u001b]8;;https://ZXQEVIL.example\u0007cron",
        },
        { ...baseEvent, id: 2, origin: "\u001b[999m" },
        { ...baseEvent, id: 1 },
      ],
      next_cursor: null,
      has_more: false,
    });
    assert.ok(!rawEvents.includes("ZXQEVIL"));
    assert.ok(!rawEvents.includes("[999m"));
    const events = stripVTControlCharacters(rawEvents);
    assert.match(events, /origin=cron/);
    // Only the first event carries a visible origin tag: the second
    // sanitizes to empty and the third has no origin at all.
    assert.equal(events.match(/origin=/g)?.length ?? 0, 1);
  });

  it("sanitizes hostile most_used_tool in telemetry stats", () => {
    const rawStats = formatTelemetryStats({
      ...baseStats,
      most_used_tool: "Bash\u001b]52;c;ZXQEVIL\u0007",
    });
    assert.ok(!rawStats.includes("ZXQEVIL"));
    assert.ok(!rawStats.includes("\u001b]52"));
    assert.match(stripVTControlCharacters(rawStats), /Top Tool:\s+Bash/);

    const csiStats = formatTelemetryStats({
      ...baseStats,
      most_used_tool: "Ba\u001b[999msh",
    });
    assert.ok(!csiStats.includes("[999m"));
    assert.match(stripVTControlCharacters(csiStats), /Top Tool:\s+Bash/);

    // A tool name that is only escape sequences sanitizes to empty: the
    // Top Tool line is omitted, not rendered blank.
    for (const hostile of ["\u001b[999m", "\u001b]52;c;ZXQEVIL\u0007"]) {
      const emptyStats = formatTelemetryStats({
        ...baseStats,
        most_used_tool: hostile,
      });
      assert.ok(!emptyStats.includes("ZXQEVIL"));
      assert.ok(!emptyStats.includes("Top Tool:"));
    }
  });
});

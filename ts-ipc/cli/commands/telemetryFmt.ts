import {
  BOLD,
  DIM,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  RESET,
} from "../../colors.js";
import { sanitizeTerminalText } from "../../sanitize.js";
import type {
  TelemetryEventRecord,
  TelemetryEventsResult,
  TelemetryStatsResult,
  TelemetryTrendsResult,
} from "../../protocol/telemetry.js";

/**
 * Parse `--since <dur|date>` (e.g. `1h`, `24h`, `7d`, `30m`, Unix seconds, or
 * ISO-8601 date) into Unix epoch seconds. Returns `null` on invalid input.
 */
export function parseSinceFlag(raw: string, nowMs = Date.now()): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const safeEpoch = (epoch: number): number | null =>
    Number.isSafeInteger(epoch) && epoch >= 0 ? epoch : null;
  const dur = /^(\d+)([smhdw])$/i.exec(trimmed);
  if (dur) {
    const qty = Number(dur[1]);
    if (!Number.isSafeInteger(qty)) return null;
    const unit = dur[2].toLowerCase();
    const mult =
      unit === "s"
        ? 1
        : unit === "m"
          ? 60
          : unit === "h"
            ? 3600
            : unit === "d"
              ? 86_400
              : 604_800;
    return safeEpoch(Math.floor(nowMs / 1000) - qty * mult);
  }
  if (/^\d+$/.test(trimmed)) {
    return safeEpoch(Number(trimmed));
  }
  const parsed = Date.parse(trimmed);
  return Number.isNaN(parsed) ? null : safeEpoch(Math.floor(parsed / 1000));
}

/**
 * Promise-guard measurement lines (#1058): total firings, per-trigger
 * breakdown, and the retry-tool count with its rate. Always rendered —
 * a session with no firings shows 0, never an absent section. Shared by
 * `kervan telemetry`, the REPL `/telemetry`, and `/evolution stats`.
 */
export function formatPromiseNudges(
  result: Pick<
    TelemetryStatsResult,
    "promise_nudges_by_trigger" | "promise_nudge_retry_tool_calls"
  >,
): string[] {
  const byTrigger = result.promise_nudges_by_trigger ?? {};
  const total = Object.values(byTrigger).reduce((a, b) => a + b, 0);
  const retryTools = result.promise_nudge_retry_tool_calls ?? 0;
  const rate = total > 0 ? ((retryTools / total) * 100).toFixed(1) : "0.0";
  const lines = [`  ${FG_WHITE}Promise Nudges:${RESET} ${total}`];
  for (const [trigger, count] of Object.entries(byTrigger)) {
    lines.push(`    ${DIM}${sanitizeTerminalText(trigger)}${RESET} ${count}`);
  }
  lines.push(`  ${FG_WHITE}Nudge Retry Tool:${RESET} ${retryTools} (${rate}%)`);
  return lines;
}

/**
 * Per-origin turns/tokens (#1106): union of both maps' keys, sorted for
 * deterministic output, every key/value sanitized. Always rendered — a
 * window with no attributed turns shows `none`, never an absent section
 * (mirrors formatPromiseNudges).
 */
function formatTurnsByOrigin(
  result: Pick<TelemetryStatsResult, "turns_by_origin" | "tokens_by_origin">,
): string[] {
  const turnsByOrigin = result.turns_by_origin ?? {};
  const tokensByOrigin = result.tokens_by_origin ?? {};
  const origins = [
    ...new Set([...Object.keys(turnsByOrigin), ...Object.keys(tokensByOrigin)]),
  ].sort();
  if (origins.length === 0) {
    return [`  ${FG_WHITE}Turns by Origin:${RESET} none`];
  }
  const lines = [`  ${FG_WHITE}Turns by Origin:${RESET}`];
  for (const origin of origins) {
    const name = sanitizeTerminalText(origin);
    const turns = sanitizeTerminalText(turnsByOrigin[origin] ?? 0);
    const tokens = sanitizeTerminalText(tokensByOrigin[origin] ?? 0);
    lines.push(`    ${DIM}${name}${RESET} ${turns} turns · ${tokens} tok`);
  }
  return lines;
}

/**
 * Policy refusals (#1403): lifetime count of refused Shell commands by closed
 * refusal kind. Always rendered — a store with no refusals shows `0`, never an
 * absent section.
 */
function formatPolicyRefusals(
  result: Pick<TelemetryStatsResult, "policy_refusals">,
): string[] {
  const refusals = result.policy_refusals;
  const total = refusals?.total ?? 0;
  const lines = [
    `  ${FG_WHITE}Policy Refusals:${RESET} ${sanitizeTerminalText(total)}`,
  ];
  for (const entry of refusals?.by_kind ?? []) {
    const kind = sanitizeTerminalText(entry.kind);
    const count = sanitizeTerminalText(entry.refusals);
    lines.push(`    ${DIM}${kind}${RESET} ${count}`);
  }
  return lines;
}

/** Per-turn TTFT percentiles (#1167); always rendered, `n/a` with no samples. */
function formatTtft(
  result: Pick<
    TelemetryStatsResult,
    "ttft_ms_p50" | "ttft_ms_p90" | "ttft_ms_p99" | "ttft_sample_count"
  >,
): string {
  const p50 = result.ttft_ms_p50;
  const p90 = result.ttft_ms_p90;
  const p99 = result.ttft_ms_p99;
  if (p50 == null && p90 == null && p99 == null) {
    return `  ${FG_WHITE}TTFT:${RESET}           n/a`;
  }
  const ms = (v: number | null | undefined) =>
    v == null ? "n/a" : `${sanitizeTerminalText(v)}ms`;
  const samples =
    typeof result.ttft_sample_count === "number"
      ? ` (n=${sanitizeTerminalText(result.ttft_sample_count)})`
      : "";
  return `  ${FG_WHITE}TTFT:${RESET}           p50 ${ms(p50)} · p90 ${ms(p90)} · p99 ${ms(p99)}${samples}`;
}

export function formatTelemetryStats(result: TelemetryStatsResult): string {
  const lines = [
    `\n${FG_ORANGE}${BOLD}Telemetry Stats${RESET}\n`,
    `  ${FG_WHITE}Recording:${RESET}      ${result.enabled ? "on" : "off"}`,
    `  ${FG_WHITE}Turns:${RESET}          ${result.total_turns}` +
      (result.failed_turns || result.aborted_turns
        ? ` (${result.failed_turns ?? 0} failed, ${result.aborted_turns ?? 0} aborted)`
        : ""),
    `  ${FG_WHITE}Tokens:${RESET}         ${(result.total_tokens / 1000).toFixed(1)}K`,
    `  ${FG_WHITE}Cost:${RESET}           $${result.total_cost_usd.toFixed(4)}`,
    `  ${FG_WHITE}Tools Called:${RESET}   ${result.total_tools_called}`,
    `  ${FG_WHITE}Sessions:${RESET}       ${result.sessions_count}`,
    `  ${FG_WHITE}Files Modified:${RESET} ${result.files_modified}`,
    `  ${FG_WHITE}Avg Response:${RESET}   ${result.avg_response_time_ms.toFixed(0)}ms`,
    formatTtft(result),
  ];
  // A most_used_tool that is only escape sequences sanitizes to empty;
  // omit the line rather than rendering a blank "Top Tool:" (mirrors the
  // origin tag handling in formatEventLine).
  const topTool = result.most_used_tool
    ? sanitizeTerminalText(result.most_used_tool)
    : "";
  if (topTool.trim()) {
    lines.push(`  ${FG_WHITE}Top Tool:${RESET}       ${topTool}`);
  }
  lines.push(...formatPromiseNudges(result));
  lines.push(...formatTurnsByOrigin(result));
  lines.push(...formatPolicyRefusals(result));
  if (result.shell_usage?.programs.length) {
    lines.push(`  ${DIM}Shell Usage (lifetime):${RESET}`);
    for (const p of result.shell_usage.programs.slice(0, 8)) {
      const name = sanitizeTerminalText(p.program);
      lines.push(
        `    ${FG_WHITE}${name}${RESET} ${DIM}×${p.invocations}${RESET}`,
      );
    }
  }
  return `${lines.join("\n")}\n`;
}

export function formatTelemetryTrends(result: TelemetryTrendsResult): string {
  if (result.count === 0) {
    return `\n${DIM}No telemetry data for the last ${result.days} days.${RESET}\n`;
  }
  const lines = [
    `\n${FG_ORANGE}${BOLD}Daily Trends${RESET} ${DIM}(last ${result.days} days)${RESET}\n`,
    `  ${DIM}Date         Turns  Tokens    Cost     Tools  Sessions${RESET}`,
  ];
  for (const d of result.daily) {
    const tokensK = `${(d.tokens / 1000).toFixed(1)}K`;
    lines.push(
      `  ${FG_WHITE}${d.date}${RESET}  ${String(d.turns).padStart(5)}  ${tokensK.padStart(7)}  $${d.cost.toFixed(3).padStart(7)}  ${String(d.tools).padStart(5)}  ${String(d.sessions).padStart(8)}`,
    );
  }
  return `${lines.join("\n")}\n`;
}

function formatEventLine(ev: TelemetryEventRecord): string {
  const ts = new Date(ev.timestamp * 1000).toISOString();
  if (ev.kind === "tool_health") {
    const detail = ev.detail ? ` — ${sanitizeTerminalText(ev.detail)}` : "";
    const name = sanitizeTerminalText(ev.tool_name ?? "?");
    const status = sanitizeTerminalText(ev.tool_status ?? "?");
    return `  ${ts}  [tool_health] ${name} -> ${status}${detail}`;
  }
  const statusColor = ev.outcome === "completed" ? FG_GREEN : FG_RED;
  const errSuffix = ev.error_code
    ? ` (${sanitizeTerminalText(ev.error_code)})`
    : "";
  const model = ev.model ? ` · ${sanitizeTerminalText(ev.model)}` : "";
  const tokens = (ev.tokens_in ?? 0) + (ev.tokens_out ?? 0);
  const tools =
    ev.tool_calls?.map((t) => sanitizeTerminalText(t.tool_name)).join(",") ??
    "";
  const toolsSuffix = tools ? ` · tools=[${tools}]` : "";
  const outcome = sanitizeTerminalText(ev.outcome ?? "turn");
  // Origin is absent on ordinary turns; an origin that sanitizes to empty
  // (e.g. only escape sequences) renders no tag at all.
  const origin = ev.origin ? sanitizeTerminalText(ev.origin) : "";
  const originSuffix = origin ? ` · origin=${origin}` : "";
  const ttftSuffix =
    typeof ev.first_token_ms === "number"
      ? ` · ttft=${sanitizeTerminalText(ev.first_token_ms)}ms`
      : "";
  const attemptsSuffix =
    typeof ev.attempts === "number" && ev.attempts > 1
      ? ` · attempts=${sanitizeTerminalText(ev.attempts)}`
      : "";
  return `  ${ts}  ${statusColor}${outcome}${RESET}${errSuffix}${model} · ${tokens} tok · ${ev.duration_ms ?? 0}ms${toolsSuffix}${originSuffix}${ttftSuffix}${attemptsSuffix}`;
}

export function formatTelemetryEvents(page: TelemetryEventsResult): string {
  if (page.events.length === 0) {
    return `\n${DIM}No telemetry events matching filter.${RESET}\n`;
  }
  const lines = [
    `\n${FG_ORANGE}${BOLD}Telemetry Events${RESET} (${page.events.length})\n`,
    ...page.events.map(formatEventLine),
  ];
  if (page.has_more && page.next_cursor) {
    lines.push(
      `\n  ${DIM}Next cursor: ${sanitizeTerminalText(page.next_cursor)}${RESET}`,
    );
  }
  return `${lines.join("\n")}\n`;
}

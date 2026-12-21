/**
 * Telemetry row model (#1238; ported from `smartui.js`).
 *
 * Per-run tokens/cost over the same rotating feed as the activity feed.
 * `teleRow` normalises `task.completed`, `dispatch.remote` and
 * `fixture.run.end` records into one display shape (extras may arrive
 * nested or flat). Grouping lives in `telemetryGroup.ts`; export rows
 * in `telemetryExport.ts`.
 */
import { FEED_MAX_ROWS, FEED_PATH, FEED_POLL_MS, nodeBadge } from "./feed";
import type { FeedEvent } from "./types";

export const TELEMETRY_PATH = FEED_PATH;
export const TELEMETRY_POLL_MS = FEED_POLL_MS;
export const TELEMETRY_MAX_ROWS = FEED_MAX_ROWS;

/** Normalised telemetry display row (see `teleRow`). */
export interface TeleRow {
  ts: unknown;
  agent: string;
  runId: string;
  isRollup: boolean;
  isFixture: boolean;
  detail: unknown[] | null;
  tokens: number;
  tokensKnown: boolean;
  failed: boolean;
  node: string;
  toolCalls: number | null;
  model: string;
  cost: number;
  ms: number;
  turns: number;
  success: unknown;
  agents: number;
  summary: string;
}

/** Bar width % for tokens vs the max in the current view (min 2% when > 0). */
export function telemetryBar(tokens: unknown, max: unknown): number {
  const t = Math.max(0, Number(tokens) || 0);
  const m = Math.max(0, Number(max) || 0);
  if (m <= 0 || t <= 0) return 0;
  return Math.min(100, Math.max(2, Math.round((t / m) * 100)));
}

export function teleTime(ts: unknown): string {
  const d = new Date(ts as string);
  if (Number.isNaN(d.getTime())) return String(ts || "—");
  const p = (x: number): string => String(x).padStart(2, "0");
  return p(d.getHours()) + ":" + p(d.getMinutes()) + ":" + p(d.getSeconds());
}

export function teleCost(v: unknown): string {
  const n = Number(v);
  return "$" + (Number.isFinite(n) ? n.toFixed(4) : "0.0000");
}

export function teleDuration(ms: unknown): string {
  const n = Number(ms);
  if (!Number.isFinite(n) || n < 0) return "—";
  if (n < 1000) return Math.round(n) + "ms";
  const s = n / 1000;
  if (s < 60) return Math.round(s * 10) / 10 + "s";
  const m = Math.floor(s / 60);
  return m + "m" + Math.round(s - m * 60) + "s";
}

/** Agent ids truncate at 24 chars so long dispatcher ids fit. */
export function teleTrunc(s: unknown): string {
  const v = String(s ?? "—");
  return v.length > 24 ? v.slice(0, 23) + "…" : v;
}

function asRecord(v: unknown): Record<string, unknown> {
  return v && typeof v === "object" && !Array.isArray(v)
    ? (v as Record<string, unknown>)
    : {};
}

/**
 * Normalise one feed event into a display row (or `null`). Extras may
 * arrive nested (`ev.extras`) or merged flat. `dispatch.remote` rows
 * carry the executing node's 8-char badge; `fixture.run.end` rows parse
 * the fixture/run ids out of the reason text. `tokensKnown` records
 * whether the emitter actually sent a count, so exports can leave the
 * cell empty instead of inventing a zero.
 */
export function teleRow(ev: FeedEvent | null | undefined): TeleRow | null {
  if (!ev || typeof ev !== "object") return null;
  const kind = ev.kind;
  if (
    kind !== "task.completed" &&
    kind !== "dispatch.remote" &&
    kind !== "fixture.run.end"
  ) {
    return null;
  }
  const ex =
    ev.extras && typeof ev.extras === "object" && !Array.isArray(ev.extras)
      ? asRecord(ev.extras)
      : (ev as Record<string, unknown>);
  if (kind === "fixture.run.end") {
    const m = /fixture '([^']+)' run (\S+)$/.exec(
      String(ex.reason ?? ev.reason ?? ""),
    );
    return {
      ts: ev.ts,
      agent: m ? m[1] : "fixture",
      runId: m ? m[2] : "",
      isRollup: false,
      isFixture: true,
      detail: null,
      tokens: Number(ex.tokens_used) || 0,
      tokensKnown:
        Number.isFinite(Number(ex.tokens_used)) && ex.tokens_used != null,
      failed: ex.ok === false,
      node: ev.node ? nodeBadge(ev.node) : "",
      toolCalls: null,
      model: "",
      cost: Number(ex.cost_usd),
      ms: Number(ex.duration_ms),
      turns: 0,
      success: undefined,
      agents: 0,
      summary: String(ex.summary ?? ""),
    };
  }
  const agent = String(ev.agent ?? ex.agent ?? ex.alias ?? "?");
  const detail = Array.isArray(ex.agents_detail)
    ? (ex.agents_detail as unknown[])
    : null;
  const isRollup =
    agent === "team-rollup" || Boolean(ex.rollup) || Boolean(detail);
  const inOut = (Number(ex.tokens_in) || 0) + (Number(ex.tokens_out) || 0);
  const tokens = isRollup
    ? Number(ex.tokens_total) || 0
    : Number(ex.tokens ?? inOut) || 0;
  const tokensKnown = isRollup
    ? Number.isFinite(Number(ex.tokens_total)) && ex.tokens_total != null
    : Number.isFinite(Number(tokens)) &&
      (ex.tokens != null || ex.tokens_in != null || ex.tokens_out != null);
  const failed = ex.ok === false || String(ex.status ?? "") === "failed";
  return {
    ts: ev.ts,
    agent,
    runId: "",
    isRollup,
    isFixture: false,
    detail,
    tokens,
    tokensKnown,
    failed,
    node: ev.node ? nodeBadge(ev.node) : "",
    toolCalls: ex.tool_calls == null ? null : Number(ex.tool_calls) || 0,
    model: String(ex.model ?? ""),
    cost: Number(ex.cost_usd),
    ms: Number(ex.duration_ms),
    turns: Number(ex.turns),
    success: ex.success,
    agents: Number(ex.agents) || (detail ? detail.length : 0),
    summary: "",
  };
}

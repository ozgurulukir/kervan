/**
 * Telemetry grouping (#1238; ported from `smartui.js`).
 *
 * Newest-first rows group into rollup headers with per-agent children.
 * A rollup's `agents_detail` is authoritative; same-agent standalone
 * lines are duplicates and skipped, unknown-agent lines render bare,
 * and lines newer than every rollup are in-flight runs. Fixture rows
 * are drawn outside this grouping — as is the fold that drops a fixture
 * run's two task-side copies (its sole agent's line and the wrapper
 * team's rollup), which would otherwise spend it three times.
 */
import { teleRow, type TeleRow } from "./telemetry";

export interface TeleGroupEntry {
  kind: "rollup" | "agent";
  row: TeleRow;
}

function detailAgentId(d: unknown): string {
  const rec = d && typeof d === "object" ? (d as Record<string, unknown>) : {};
  return String(rec.agent ?? rec.id ?? "");
}

/** Group newest-first rows into display descriptors. */
export function teleGroup(evs: readonly TeleRow[]): TeleGroupEntry[] {
  const out: TeleGroupEntry[] = [];
  const fxRunIds = new Set<string>();
  evs.forEach((r) => {
    if (r.isFixture && r.runId) fxRunIds.add(String(r.runId));
  });
  let i = 0;
  while (i < evs.length) {
    const r = evs[i];
    if (r.isFixture) {
      i++;
      continue;
    }
    // A node-badged row (dispatch.remote) is a peer's attribution, never
    // a duplicate of the local run — it is left alone by the fixture fold.
    if (!r.isRollup && !r.node && fxRunIds.has(String(r.agent))) {
      i++;
      continue;
    }
    if (
      r.isRollup &&
      r.detail &&
      r.detail.length &&
      r.detail.every((d) => fxRunIds.has(detailAgentId(d)))
    ) {
      // Fixture wrapper team: drop the rollup, then attribute whatever
      // else sits in this stretch as the no-detail branch does.
      const childIds = new Set(r.detail.map(detailAgentId));
      i++;
      while (i < evs.length && !evs[i].isRollup && !evs[i].isFixture) {
        if (!childIds.has(String(evs[i].agent)))
          out.push({ kind: "agent", row: evs[i] });
        i++;
      }
      continue;
    }
    if (!r.isRollup) {
      out.push({ kind: "agent", row: r });
      i++;
      continue;
    }
    out.push({ kind: "rollup", row: r });
    if (r.detail && r.detail.length) {
      r.detail.forEach((d) => {
        const c = teleRow({
          kind: "task.completed",
          agent: detailAgentId(d) || undefined,
          extras: d as Record<string, unknown>,
        });
        if (c) out.push({ kind: "agent", row: c });
      });
      const childIds = new Set(r.detail.map(detailAgentId));
      i++;
      while (i < evs.length && !evs[i].isRollup && !evs[i].isFixture) {
        if (!childIds.has(String(evs[i].agent)))
          out.push({ kind: "agent", row: evs[i] });
        i++;
      }
    } else {
      i++;
      while (i < evs.length && !evs[i].isRollup && !evs[i].isFixture) {
        out.push({ kind: "agent", row: evs[i] });
        i++;
      }
    }
  }
  return out;
}

/** Fixture spend group totals over the fixture rows in view. */
export function teleFixtureTotals(rows: readonly TeleRow[]): {
  runs: number;
  tokens: number;
  cost: number;
} {
  let tokens = 0;
  let cost = 0;
  (Array.isArray(rows) ? rows : []).forEach((r) => {
    tokens += Number(r && r.tokens) || 0;
    cost += Number(r && r.cost) || 0;
  });
  const runs = Array.isArray(rows) ? rows.length : 0;
  return { runs, tokens, cost };
}

/**
 * "N runs" chip count: completed runs are the grouped rollup headers,
 * never raw rollup lines (a fixture wrapper team's is folded) nor
 * per-agent lines.
 */
export function teleRunCount(groups: readonly TeleGroupEntry[]): number {
  const list = Array.isArray(groups) ? groups : [];
  return list.filter((g) => g && g.kind === "rollup").length;
}

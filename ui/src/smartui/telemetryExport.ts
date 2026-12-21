/**
 * Telemetry export model (#1238, #316; ported from `smartui.js`).
 *
 * Fixed columns so downloads from two panels line up in a spreadsheet.
 * `teleExportRows` walks the same `teleGroup` descriptors the panel
 * draws (rollup headers + `agents_detail` children, standalone lines,
 * then the fixture group), so the file carries exactly what the
 * operator sees — never truncated; a marker row says how many rows
 * the DOM cap hid. Money/duration stay plain dot-decimal numbers; a
 * value the emitter never sent is an empty cell, never a fabricated 0.
 */
import { TELEMETRY_MAX_ROWS, type TeleRow } from "./telemetry";
import { teleGroup } from "./telemetryGroup";

/** Fixed export columns (Time … Summary), in file order. */
export const TELE_EXPORT_COLUMNS = [
  { label: "Time" },
  { label: "Agent" },
  { label: "Kind" },
  { label: "Status" },
  { label: "Tokens" },
  { label: "Cost USD" },
  { label: "Duration ms" },
  { label: "Turns" },
  { label: "Model" },
  { label: "Node" },
  { label: "Summary" },
] as const;

/**
 * Status cell, decided by the renderer's own predicate: agent/fixture
 * lines fail on `failed`; rollup headers fail on `success === false`.
 * Reading the same fields the badges read keeps the file reconcilable
 * with the panel.
 */
export function teleExportStatus(r: TeleRow): string {
  return r.failed || r.success === false ? "failed" : "ok";
}

/** One teleRow model row → one export record (TELE_EXPORT_COLUMNS order). */
export function teleExportRow(r: TeleRow | null | undefined): string[] {
  const row = r ?? ({} as TeleRow);
  return [
    String(row.ts == null ? "" : row.ts),
    String(row.agent == null ? "" : row.agent),
    row.isFixture ? "fixture" : row.isRollup ? "rollup" : "agent",
    teleExportStatus(row),
    row.tokensKnown === false ? "" : String(Number(row.tokens) || 0),
    Number.isFinite(row.cost) ? row.cost.toFixed(4) : "",
    Number.isFinite(row.ms) ? String(Math.round(row.ms)) : "",
    Number(row.turns) ? String(Number(row.turns)) : "",
    String(row.model || ""),
    String(row.node || ""),
    String(row.summary || ""),
  ];
}

/** Marker row emitted when the panel's DOM cap hides rows. */
export function teleHiddenRow(hidden: number): string[] {
  return [
    "",
    "",
    "hidden",
    "",
    "",
    "",
    "",
    "",
    "",
    "",
    "… " + hidden + " rows hidden (DOM cap)",
  ];
}

/**
 * The teleRow model (newest first) → export rows, in exactly the order
 * the panel draws them. `cap` is the panel's DOM cap (default
 * `TELEMETRY_MAX_ROWS`): when it hides rows, a final marker row says
 * so. The data itself is never truncated.
 */
export function teleExportRows(
  evs: readonly TeleRow[] | null | undefined,
  cap?: number,
): string[][] {
  const list = (Array.isArray(evs) ? evs : []).filter(Boolean);
  const limit = Number(cap) > 0 ? Number(cap) : TELEMETRY_MAX_ROWS;
  const groups = teleGroup(list);
  const fixtures = list.filter((r) => r.isFixture);
  const out = groups
    .map((g) => g.row)
    .concat(fixtures)
    .map((r) => teleExportRow(r));
  const hidden =
    Math.max(0, groups.length - limit) + Math.max(0, fixtures.length - limit);
  if (hidden) out.push(teleHiddenRow(hidden));
  return out;
}

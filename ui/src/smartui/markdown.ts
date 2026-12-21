/**
 * Pure GFM Markdown table serializer (#1238, #316; ported from
 * `smartui.js`). Columns + rows in, text out — no DOM, no round-trip.
 * Backslashes are escaped before pipes so a cell can never break out of
 * the table; newlines fold to spaces. Rows pad to the column count.
 */
import { cellText, colLabel } from "./csv";
import type { CellValue, ColumnDef } from "./types";

/** Escape one markdown table cell (backslash first, then pipe, then LF). */
export function mdCell(v: unknown): string {
  return String(v == null ? "" : v)
    .replace(/\\/g, "\\\\")
    .replace(/\|/g, "\\|")
    .replace(/\r?\n/g, " ");
}

/**
 * Columns + rows → GitHub-flavoured markdown table. No columns → `""`
 * (there is no table to align against).
 */
export function toMarkdown(
  columns: readonly ColumnDef[] | null | undefined,
  rows: readonly (readonly CellValue[])[] | null | undefined,
): string {
  const cols = Array.isArray(columns) ? columns : [];
  if (!cols.length) return "";
  const width = cols.length;
  const line = (cells: readonly string[]): string =>
    "| " + cells.join(" | ") + " |";
  const out = [
    line(cols.map((c) => mdCell(colLabel(c)))),
    line(cols.map(() => "---")),
  ];
  (Array.isArray(rows) ? rows : []).forEach((r) => {
    const cells = Array.isArray(r) ? r : [];
    const padded: string[] = [];
    for (let i = 0; i < width; i++) padded.push(mdCell(cellText(cells[i])));
    out.push(line(padded));
  });
  return out.join("\n");
}

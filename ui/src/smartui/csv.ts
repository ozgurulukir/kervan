/**
 * Pure RFC-4180 CSV serializer (#1238, #316; ported from `smartui.js`).
 *
 * Columns + rows in, text out — no DOM scraping, no server round-trip.
 * Fields carrying a quote, comma, CR or LF are quoted (embedded quotes
 * doubled); cells a spreadsheet would evaluate as a formula (`=`, `+`,
 * `-`, `@`, TAB, CR) get a leading apostrophe so a hostile cell cannot
 * run on open (CSV injection). `toCsv` stays BOM-free so the serializer
 * composes; `csvText` is the exact file text a download writes (UTF-8
 * BOM + body), which is what makes Excel read unicode labels as UTF-8.
 */
import type { CellValue, ColumnDef } from "./types";

/** UTF-8 byte-order mark prepended to every CSV download (#316). */
export const CSV_BOM = "\uFEFF";

/** Flatten a cell (scalar or `{text, tone}`) to plain text. */
export function cellText(cell: unknown): string {
  if (cell && typeof cell === "object") {
    const text = (cell as { text?: unknown }).text;
    return String(text == null ? "" : text);
  }
  return cell == null ? "" : String(cell);
}

/** Column label: `{label}` objects as documented, bare strings tolerated. */
export function colLabel(c: ColumnDef): string {
  return c && typeof c === "object" ? cellText(c.label) : cellText(c);
}

/** One RFC-4180 field with the formula-injection guard applied first. */
export function csvField(v: unknown): string {
  let s = String(v == null ? "" : v);
  if (/^[=+\-@\t\r]/.test(s)) s = "'" + s;
  if (/[",\r\n]/.test(s)) s = '"' + s.replace(/"/g, '""') + '"';
  return s;
}

/**
 * Columns + rows → RFC-4180 CSV text (LF line breaks, dot decimals). The
 * header row leads when columns are declared; no rows → header only;
 * no columns → body only (or `""` when both are empty).
 */
export function toCsv(
  columns: readonly ColumnDef[] | null | undefined,
  rows: readonly (readonly CellValue[])[] | null | undefined,
): string {
  const cols = Array.isArray(columns) ? columns : [];
  const body = (Array.isArray(rows) ? rows : []).map((r) =>
    (Array.isArray(r) ? r : []).map((c) => csvField(cellText(c))).join(","),
  );
  if (!cols.length) return body.join("\n");
  const head = cols.map((c) => csvField(colLabel(c))).join(",");
  return [head].concat(body).join("\n");
}

/** Pure: the exact CSV file text a download writes (BOM + RFC-4180 body). */
export function csvText(
  columns: readonly ColumnDef[] | null | undefined,
  rows: readonly (readonly CellValue[])[] | null | undefined,
): string {
  return CSV_BOM + toCsv(columns, rows);
}

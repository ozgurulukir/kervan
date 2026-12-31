/**
 * Terminal width in columns, or `fallback` when stdout reports no usable
 * width. `process.stdout.columns` is undefined on pipes and can be 0,
 * negative or NaN for a degenerate terminal; feeding those values into a
 * `"─".repeat(cols - 2)` count throws RangeError (#1517).
 */
export function terminalColumns(fallback: number): number {
  const { columns } = process.stdout;
  return typeof columns === "number" && Number.isFinite(columns) && columns > 0
    ? columns
    : fallback;
}

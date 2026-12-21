/**
 * Export opt-in gate + filename (#1238, #316; ported from `smartui.js`).
 *
 * A panel exports only when its spec says `"export": true`; absent, the
 * renderer draws exactly what it drew before the feature existed.
 * `exportFormats` narrows the set (a bare string is tolerated); unknown
 * names are dropped and an unusable value falls back to every format.
 */
import { lowerValue } from "./tones";

/** Every format this client can emit, in button order. */
export const EXPORT_FORMATS = ["csv", "md"] as const;
export type ExportFormat = (typeof EXPORT_FORMATS)[number];

/** Pure: the formats a spec node opted into (`[]` = no export affordance). */
export function exportFormats(node: unknown): ExportFormat[] {
  const n =
    node && typeof node === "object" && !Array.isArray(node)
      ? (node as Record<string, unknown>)
      : {};
  if (n.export !== true) return [];
  const asked: unknown[] = Array.isArray(n.exportFormats)
    ? n.exportFormats
    : typeof n.exportFormats === "string"
      ? [n.exportFormats]
      : [...EXPORT_FORMATS];
  const out = EXPORT_FORMATS.filter((f) =>
    asked.some((a) => lowerValue(a) === f),
  );
  return out.length ? [...out] : [...EXPORT_FORMATS];
}

/** `kervan-<panel>-<YYYY-MM-DD>.<ext>` (local date, dot decimals). */
export function exportFilename(
  panel: string,
  format: string,
  date: Date = new Date(),
): string {
  const p = (x: number): string => String(x).padStart(2, "0");
  return (
    "kervan-" +
    (panel || "panel") +
    "-" +
    date.getFullYear() +
    "-" +
    p(date.getMonth() + 1) +
    "-" +
    p(date.getDate()) +
    "." +
    (format || "txt")
  );
}

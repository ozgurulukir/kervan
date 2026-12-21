/**
 * Defensive spec-field accessors (#1238). Specs are agent-authored JSON:
 * every component reads fields through these so a malformed node renders
 * empty/defaults instead of throwing. Error boundaries in `SmartUI.tsx`
 * remain the last-resort guard for genuinely broken shapes.
 */
import type { SpecNode } from "./types";

/** Array field or empty list (never throws on non-array input). */
export function arr(v: unknown): unknown[] {
  return Array.isArray(v) ? v : [];
}

/** Record view of an unknown value (`{}` for non-objects/arrays). */
export function rec(v: unknown): Record<string, unknown> {
  return v && typeof v === "object" && !Array.isArray(v)
    ? (v as Record<string, unknown>)
    : {};
}

/** String field: nullish → `""`, otherwise `String(v)`. */
export function str(v: unknown): string {
  return v == null ? "" : String(v);
}

/** Number field: non-finite/absent → `0`. */
export function num(v: unknown): number {
  const n = Number(v);
  return Number.isFinite(n) ? n : 0;
}

/** Node field by key. */
export function field(node: SpecNode, key: string): unknown {
  return node[key];
}

/** Object items of an array field (non-object entries dropped). */
export function recItems(
  node: SpecNode,
  key: string,
): Record<string, unknown>[] {
  return arr(node[key]).filter(
    (it): it is Record<string, unknown> =>
      Boolean(it) && typeof it === "object" && !Array.isArray(it),
  );
}

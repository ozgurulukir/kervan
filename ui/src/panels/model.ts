/**
 * Narrowing helpers shared by the panel models (#1239).
 *
 * Panel payloads arrive as `unknown` wire data; every model builder
 * below funnels through these so a malformed reply degrades to an
 * empty/placeholder row instead of throwing mid-render (the legacy
 * panels relied on the same discipline — see `projectsPanel.js`).
 */

export function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

export function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

/** String field, or `fallback` when the value is not a non-empty string. */
export function textOf(value: unknown, fallback = ""): string {
  return typeof value === "string" && value ? value : fallback;
}

/** String form for display (numbers included), `fallback` when absent. */
export function displayOf(value: unknown, fallback = ""): string {
  if (typeof value === "string") return value;
  if (typeof value === "number" && Number.isFinite(value)) return String(value);
  return fallback;
}

export function numOf(value: unknown, fallback = 0): number {
  const n = Number(value);
  return Number.isFinite(n) ? n : fallback;
}

export function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

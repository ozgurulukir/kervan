/**
 * SmartUI spec types (#1238).
 *
 * A spec is agent-authored JSON arriving over the wire, so every field is
 * `unknown` at the boundary and narrowed defensively by the pure helpers
 * (`normalize.ts`, `subst.ts`). Components never trust a field's shape:
 * a malformed node degrades to an inert placeholder, never a crash.
 */

/** Defensive tone set: unknown/misspelled tones fall back per component. */
export type Tone = "ok" | "warn" | "error" | "info" | "accent";

/** One node of the nested spec tree (or one built by `flatToTree`). */
export interface SpecNode {
  type?: string;
  children?: unknown;
  [key: string]: unknown;
}

/** A flat `{root, elements}` spec before normalization. */
export interface FlatSpec {
  root?: unknown;
  elements?: Record<string, unknown>;
  data?: Record<string, { path?: unknown }>;
  [key: string]: unknown;
}

/** Table cell: scalar, or `{text, tone}` for a toned badge cell. */
export type CellValue =
  | string
  | number
  | boolean
  | null
  | undefined
  | { text?: unknown; tone?: unknown };

/** Table column: `{label, width?, align?}` as documented, bare string tolerated. */
export type ColumnDef =
  string | { label?: unknown; width?: unknown; align?: unknown };

/** One fleet-feed event row (JSONL record; fields vary by emitter). */
export interface FeedEvent {
  ts?: unknown;
  kind?: unknown;
  node?: unknown;
  correlation_id?: unknown;
  ok?: unknown;
  agent?: unknown;
  alias?: unknown;
  [key: string]: unknown;
}

/** Normalised tier-1 feed filter: three ANDed axes, all optional. */
export interface FeedFilterState {
  q: string;
  kind: string;
  tone: string;
}

/** Minimal storage seam for feed reactions (injected, node-testable). */
export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

/** Live-data declarations on a spec: `{name: {path}}` bound via Transport. */
export type DataDecls = Record<string, { path?: unknown }>;

/** Interpolation context built from live dataset values (`subst.ts`). */
export type SubstContext = Record<string, unknown>;

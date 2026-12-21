/**
 * Catalog-history scrubber models (#1239): `catalogHistory` reply ->
 * min/max seq bounds for the time-travel slider, and the recorded-at
 * timestamp label for a seq. Split from `causalGraph.ts`.
 */
import { asArray, asRecord } from "./model";

/** History reply -> scrubber bounds (min/max seq over numeric events). */
export function historyBounds(data: unknown): {
  events: Array<Record<string, unknown>>;
  minSeq: number;
  maxSeq: number;
} | null {
  const record = asRecord(data);
  const events = asArray(record?.events).filter(
    (e): e is Record<string, unknown> => asRecord(e) !== null,
  );
  if (events.length === 0) return null;
  const seqs = events
    .map((e) => e.seq)
    .filter((s): s is number => typeof s === "number");
  return {
    events,
    minSeq: seqs.length > 0 ? Math.min(...seqs) : 1,
    maxSeq: seqs.length > 0 ? Math.max(...seqs) : 1,
  };
}

export function timestampForSeq(
  events: readonly Record<string, unknown>[],
  seq: number,
): string {
  const ev = events.find((e) => e.seq === seq);
  const recorded = ev?.recorded_at;
  if (typeof recorded !== "string" || !recorded) return "";
  const date = new Date(recorded);
  // Invalid dates stringify to "Invalid Date" instead of throwing;
  // show the raw recorded value rather than that placeholder.
  return Number.isNaN(date.getTime()) ? recorded : date.toLocaleTimeString();
}

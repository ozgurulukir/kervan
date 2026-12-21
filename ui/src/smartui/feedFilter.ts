/**
 * Tier-1 feed search (#1238, #317; ported from `smartui.js`).
 *
 * Client-side only: the filter runs over the rotation-merged window the
 * panel already holds, so a keystroke never refetches. Three ANDed axes
 * — text (case-insensitive substring over every rendered field, probed
 * with `indexOf`, never compiled as a regex), kind (`.*` prefix family
 * or exact), and tone (the same `feedTone` the row colour uses). The
 * view pipeline filters first, then caps, then reverses newest-first.
 */
import { FEED_MAX_ROWS, feedSummary, feedTone } from "./feed";
import type { FeedEvent, FeedFilterState } from "./types";

/** Normalise a search query — trim + lowercase (both sides match case-free). */
export function feedQuery(q: unknown): string {
  return String(q == null ? "" : q)
    .trim()
    .toLowerCase();
}

/** Does one event match a normalised text query over its rendered fields? */
export function feedMatch(
  ev: FeedEvent | null | undefined,
  q: string,
): boolean {
  if (!ev || typeof ev !== "object") return false;
  if (!q) return true;
  const hay = [
    ev.kind,
    ev.agent,
    ev.alias,
    ev.node,
    ev.correlation_id,
    ev.ts,
    feedSummary(ev),
  ]
    .filter((v) => v != null)
    .join("\n")
    .toLowerCase();
  return hay.indexOf(q) !== -1;
}

/** Kind predicate: empty matches all; `.*` is a prefix family; else exact. */
export function feedKindMatch(
  ev: FeedEvent | null | undefined,
  kind: unknown,
): boolean {
  const want = String(kind == null ? "" : kind)
    .trim()
    .toLowerCase();
  if (!want) return true;
  if (!ev || typeof ev !== "object") return false;
  const have = String(ev.kind == null ? "" : ev.kind).toLowerCase();
  if (!have) return false;
  if (want.slice(-2) === ".*") return have.indexOf(want.slice(0, -1)) === 0;
  return have === want;
}

/** Tone predicate: "errors only" / "warnings only" via the row's own tone. */
export function feedToneMatch(
  ev: FeedEvent | null | undefined,
  tone: unknown,
): boolean {
  const want = String(tone == null ? "" : tone)
    .trim()
    .toLowerCase();
  if (!want) return true;
  if (!ev || typeof ev !== "object") return false;
  return feedTone(ev) === want;
}

/**
 * Normalise filter state. Accepts a bare query string (tier-1 shorthand)
 * or the composed `{q, kind, tone}` object; unknown tones degrade to
 * "no tone" rather than hiding the feed.
 */
export function feedFilterState(filter: unknown): FeedFilterState {
  if (filter == null || typeof filter !== "object") {
    return { q: feedQuery(filter), kind: "", tone: "" };
  }
  const f = filter as Record<string, unknown>;
  const tone = String(f.tone == null ? "" : f.tone)
    .trim()
    .toLowerCase();
  return {
    q: feedQuery(f.q),
    kind: String(f.kind == null ? "" : f.kind)
      .trim()
      .toLowerCase(),
    tone: tone === "error" || tone === "warn" ? tone : "",
  };
}

/** Does this filter constrain anything? (Identity path when it does not.) */
export function feedFilterActive(filter: unknown): boolean {
  const f = feedFilterState(filter);
  return Boolean(f.q || f.kind || f.tone);
}

/** Do all three predicates pass? Text AND kind AND tone. */
export function feedPass(
  ev: FeedEvent | null | undefined,
  filter: unknown,
): boolean {
  const f = feedFilterState(filter);
  if (!ev || typeof ev !== "object") return false;
  return (
    feedMatch(ev, f.q) && feedKindMatch(ev, f.kind) && feedToneMatch(ev, f.tone)
  );
}

/**
 * Filter the feed window. An unconstrained filter returns the input
 * array itself — identity, no copy. Non-object rows are left to the
 * view pass; the filter only ever removes rows.
 */
export function feedFilter(
  rows: readonly FeedEvent[] | null | undefined,
  filter: unknown,
): readonly FeedEvent[] {
  const list = Array.isArray(rows) ? rows : [];
  if (!feedFilterActive(filter)) return list;
  return list.filter((ev) => feedPass(ev, filter));
}

/**
 * Rows the timeline draws: filtered window, junk dropped, capped to
 * `FEED_MAX_ROWS`, reversed newest-first. The filter sees the WHOLE
 * window before the DOM cap applies.
 */
export function feedView(
  rows: readonly FeedEvent[] | null | undefined,
  filter: unknown,
): FeedEvent[] {
  return feedFilter(rows, filter)
    .filter((ev) => ev && typeof ev === "object")
    .slice(-FEED_MAX_ROWS)
    .reverse();
}

/**
 * Empty-state line: drawn rows → `""`; a filter that hid rows says so
 * (`n of m rows hidden by filter`); a genuinely empty feed falls back
 * to the spec's own `emptyText`. The query is never echoed.
 */
export function feedEmptyText(
  visible: unknown,
  hidden: unknown,
  emptyText: unknown,
): string {
  const v = Math.max(0, Number(visible) || 0);
  const h = Math.max(0, Number(hidden) || 0);
  if (v > 0) return "";
  if (h > 0) {
    return (
      h +
      " of " +
      (v + h) +
      (v + h === 1 ? " row hidden by filter" : " rows hidden by filter")
    );
  }
  return String(emptyText || "No fleet events yet.");
}

/**
 * Rebuild signature: normalised filter + visible set + hidden count.
 * Between polls the panel rebuilds only when this changes — without the
 * query a keystroke is invisible; without the hidden count a filter
 * hiding every row pins the signature stale.
 */
export function feedSig(
  view: readonly FeedEvent[] | null | undefined,
  filter: unknown,
  hidden: unknown,
): string {
  const evs = Array.isArray(view) ? view : [];
  const f = feedFilterState(filter);
  const n = evs.length;
  const hid = Math.max(0, Number(hidden) || 0);
  return (
    f.q +
    "|" +
    f.kind +
    "|" +
    f.tone +
    "|" +
    n +
    ":" +
    (n ? String(evs[0]?.ts) : "") +
    "|" +
    hid
  );
}

/**
 * Activity-feed pure helpers (#1238; ported from `smartui.js`).
 *
 * The feed polls `events/live.jsonl` (tail=200, 5s cadence) through the
 * Transport data channel; this module owns the row maths: tone by
 * verdict-then-kind, trust badges, node badges, summaries, and the
 * rotation merge that keeps visible history across the 1 MiB rollover.
 */
import type { FeedEvent } from "./types";

export const FEED_PATH = "events/live.jsonl";
export const FEED_POLL_MS = 5000;
export const FEED_MAX_ROWS = 200;
export const FEED_SEARCH_DEBOUNCE_MS = 120;

/** Kind families the filter toolbar offers (`.*` = prefix family). */
export const FEED_KIND_OPTIONS = [
  { value: "dispatch.remote", label: "dispatch.remote" },
  { value: "fixture.run.*", label: "fixture.run.*" },
  { value: "mailbox.*", label: "mailbox.*" },
  { value: "trust.*", label: "trust.*" },
] as const;

/** Mutually-exclusive tone chips ("errors only" / "warnings only"). */
export const FEED_TONE_OPTIONS = [
  { value: "error", label: "errors only" },
  { value: "warn", label: "warnings only" },
] as const;

const TRUST_ICONS: Record<string, string> = {
  "trust.granted": "\u{1F6E1}\uFE0F",
  "trust.prompted": "\u{1F6E1}\uFE0F",
  "trust.revoked": "\u{1F534}",
  "trust.blocked": "\u26D4\uFE0F",
  "workspace.untrusted": "\u26A0\uFE0F",
};

/**
 * Tone for a feed event. An explicit `ok === false` means failure
 * regardless of kind — the colour follows the verdict, not the name.
 * Events without `ok` tone by kind (governance skips warn, trust splits
 * by polarity, wake/session accent, mailbox info, default ok).
 */
export function feedTone(ev: FeedEvent | null | undefined): string {
  if (ev && ev.ok === false) return "error";
  const k = String((ev && ev.kind) || "");
  if (k === "trust.granted") return "accent";
  if (k === "trust.revoked" || k === "trust.blocked") return "error";
  if (k === "trust.prompted" || k === "workspace.untrusted") return "warn";
  if (k === "fixture.run.skip") return "warn";
  if (/error|fail|crash/.test(k)) return "error";
  if (/warn|escalat/.test(k)) return "warn";
  if (/wake|session/.test(k)) return "accent";
  if (/mailbox/.test(k)) return "info";
  return "ok";
}

/**
 * Emoji badge for workspace-trust records (`null` otherwise). The
 * tooltip names the workspace: canonical path first, then scope / via /
 * reason when the record carries them.
 */
export function feedTrustBadge(
  ev: FeedEvent | null | undefined,
): { icon: string; tooltip: string } | null {
  const k = String((ev && ev.kind) || "");
  const icon = TRUST_ICONS[k];
  if (!icon) return null;
  const bits: string[] = [];
  if (ev?.canonical_path) bits.push(String(ev.canonical_path));
  if (ev?.scope) bits.push("scope=" + String(ev.scope));
  if (ev?.via) bits.push("via=" + String(ev.via));
  if (ev?.reason) bits.push("reason=" + String(ev.reason));
  return { icon, tooltip: bits.join(" \u00B7 ") || k };
}

export function feedTime(ts: unknown): string {
  const d = new Date(ts as string);
  return Number.isNaN(d.getTime()) ? String(ts || "—") : d.toLocaleTimeString();
}

/**
 * 8-char node badge. Feed `node` values arrive as a full URN
 * (`urn:kervan:node:<hex>`) or a bare hex id; the prefix is stripped
 * before slicing so badges show node identity, not the constant URN head.
 */
export function nodeBadge(node: unknown): string {
  return String(node ?? "")
    .replace(/^urn:kervan:node:/, "")
    .slice(0, 8);
}

export function wakeAge(ts: unknown): string | null {
  const d = new Date(ts as string);
  if (Number.isNaN(d.getTime())) return null;
  const s = Math.max(0, Math.floor((Date.now() - d.getTime()) / 1000));
  if (s < 60) return s + "s ago";
  if (s < 3600) return Math.floor(s / 60) + "m ago";
  if (s < 86400) return Math.floor(s / 3600) + "h ago";
  return Math.floor(s / 86400) + "d ago";
}

/** One-line summary: known framing keys dropped, extras joined `k=v`. */
export function feedSummary(ev: FeedEvent): string {
  const skip = new Set(["ts", "kind", "node", "correlation_id"]);
  const parts: string[] = [];
  for (const k of Object.keys(ev)) {
    if (skip.has(k)) continue;
    const raw = ev[k];
    const v =
      typeof raw === "object" && raw !== null ? JSON.stringify(raw) : raw;
    parts.push(k + "=" + String(v));
  }
  return parts.length ? parts.join(" ") : "—";
}

/**
 * Event identity for the rotation merge: ts + kind + correlation_id
 * (unique per emitted record). Framing-less rows fall back to
 * full-content identity.
 */
export function feedKey(ev: FeedEvent): string {
  if (ev.ts == null && ev.kind == null) return JSON.stringify(ev);
  return (
    String(ev.ts) + "\n" + String(ev.kind) + "\n" + String(ev.correlation_id)
  );
}

/**
 * Merge the previous view window with a fresh body so the feed survives
 * rotation: union, dedupe by identity, keep the newest `cap` rows
 * (oldest-first in and out; non-object rows dropped).
 */
export function mergeFeedRows(
  prev: unknown,
  next: unknown,
  cap: number,
): FeedEvent[] {
  const merged = (Array.isArray(prev) ? prev : []).filter(
    (ev): ev is FeedEvent =>
      Boolean(ev) && typeof ev === "object" && !Array.isArray(ev),
  );
  const seen = new Set(merged.map(feedKey));
  for (const ev of Array.isArray(next) ? next : []) {
    if (!ev || typeof ev !== "object" || Array.isArray(ev)) continue;
    const row = ev as FeedEvent;
    const key = feedKey(row);
    if (seen.has(key)) continue;
    seen.add(key);
    merged.push(row);
  }
  return merged.slice(-Math.max(1, cap));
}

/**
 * Tier-1 feed reactions (#1238, #318; ported from `smartui.js`).
 *
 * Operator triage state with ZERO server surface: the map lives in this
 * browser's localStorage, keyed by the rotation-merge event identity.
 * The store is INJECTED into every helper, so the contract is
 * node-testable without a DOM. A reaction is UI state only — it never
 * becomes a governance signal and never touches the row's tone.
 */
import { feedKey } from "./feed";
import type { FeedEvent, StorageLike } from "./types";

export const REACTION_NS = "kervan.smartui.feed.reactions.v1";

/** Fixed allowlist — thumbs up/down, no free-typed glyphs. */
export const REACTION_SET = [
  { value: "up", glyph: "\u{1F44D}", label: "Mark useful" },
  { value: "down", glyph: "\u{1F44E}", label: "Mark not useful" },
] as const;
export type ReactionValue = (typeof REACTION_SET)[number]["value"];

/** The browser's localStorage, or null (access itself can throw). */
export function feedStorage(): StorageLike | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

/** Allowlisted form of a reaction value (`""` when it is not one). */
export function reactionValue(v: unknown): ReactionValue | "" {
  const s = String(v == null ? "" : v);
  for (const r of REACTION_SET) if (r.value === s) return r.value;
  return "";
}

/** Storage key for one event — the rotation-merge identity. */
export function reactionKey(ev: FeedEvent | null | undefined): string {
  if (!ev || typeof ev !== "object") return "";
  return feedKey(ev);
}

function allowlisted(map: unknown): Record<string, ReactionValue> {
  const out: Record<string, ReactionValue> = {};
  if (map && typeof map === "object" && !Array.isArray(map)) {
    for (const k of Object.keys(map as Record<string, unknown>)) {
      const v = reactionValue((map as Record<string, unknown>)[k]);
      if (k && v) out[k] = v;
    }
  }
  return out;
}

/**
 * Read the reaction map. An absent key, corrupt JSON, a non-object body
 * or a throwing store degrade to `{}` — a broken store must never break
 * the feed — and every value is allowlist-filtered on the way in.
 */
export function loadReactions(
  storage: StorageLike | null | undefined,
  ns: string = REACTION_NS,
): Record<string, ReactionValue> {
  if (!storage || typeof storage.getItem !== "function") return {};
  let raw: string | null;
  try {
    raw = storage.getItem(String(ns || REACTION_NS));
  } catch {
    return {};
  }
  if (raw == null || raw === "") return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(String(raw));
  } catch {
    return {};
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
  return allowlisted(parsed);
}

/**
 * Toggle one row's reaction → a NEW map (the argument is never mutated):
 * same value again → cleared; the other value → replaced; a value
 * outside the allowlist → nothing stored.
 */
export function toggleReaction(
  map: Record<string, unknown> | null | undefined,
  key: string,
  next: unknown,
): Record<string, ReactionValue> {
  const out = allowlisted(map);
  if (!key) return out;
  const want = reactionValue(next);
  if (!want) return out;
  if (out[key] === want) delete out[key];
  else out[key] = want;
  return out;
}

/**
 * Write the map back, allowlist-filtered. Returns false on a full /
 * read-only / missing store; the caller keeps its in-memory map — a
 * reaction must never throw into the render path.
 */
export function saveReactions(
  storage: StorageLike | null | undefined,
  ns: string,
  map: Record<string, unknown> | null | undefined,
): boolean {
  if (!storage || typeof storage.setItem !== "function") return false;
  const out = allowlisted(map);
  try {
    storage.setItem(String(ns || REACTION_NS), JSON.stringify(out));
    return true;
  } catch {
    return false;
  }
}

/** Allowlist paired with pressed state for one row — the bar's draw model. */
export function reactionState(
  map: Record<string, unknown> | null | undefined,
  key: string,
): Array<{
  value: ReactionValue;
  glyph: string;
  label: string;
  pressed: boolean;
}> {
  const cur =
    map && typeof map === "object" && key ? String(map[key] || "") : "";
  return REACTION_SET.map((r) => ({
    value: r.value,
    glyph: r.glyph,
    label: r.label,
    pressed: cur === r.value,
  }));
}

/**
 * Tone tolerance + safe links (#1238, ported from `smartui.js`).
 *
 * Every consumer guards with `TONES.includes(lower(tone))` and falls back
 * to a per-component default ("default"/"info"/"accent"), so an unknown or
 * misspelled tone degrades silently — regression-safe by construction.
 * Hrefs are restricted to `http(s)`; anything else renders as `"#"`.
 */
import type { Tone } from "./types";

export const TONES: readonly Tone[] = ["ok", "warn", "error", "info", "accent"];

/** Case-insensitive enum tolerance: "OK"/"Warn" accepted as well as lowercase. */
export function lowerValue(v: unknown): unknown {
  return typeof v === "string" ? v.toLowerCase() : v;
}

export function isTone(v: unknown): v is Tone {
  return (
    typeof v === "string" &&
    (TONES as readonly string[]).includes(v.toLowerCase())
  );
}

/**
 * Normalise a spec tone to a known class suffix, or `fallback` when the
 * value is absent/unknown. `fallback` may be `"default"` (cards, timeline),
 * which is intentionally not a member of `TONES`.
 */
export function normalizeTone(v: unknown, fallback: string): string {
  return isTone(v) ? (lowerValue(v) as Tone) : fallback;
}

/** `http(s)`-only href validation; every other scheme degrades to `"#"`. */
export function safeHref(href: unknown): string {
  const s = String(href ?? "");
  return /^https?:\/\//i.test(s) ? s : "#";
}

/**
 * Mailbox display text helpers (#1239): alias stripping, timestamps,
 * and payload unwrapping. Split from `mailbox.ts` to keep each
 * module inside the 200-line budget.
 */
import { asRecord, displayOf, textOf } from "./model";
import type {
  AttestationClass,
  MailboxMessage,
  MailboxProvenance,
} from "./mailbox";

/**
 * Display-strip for peer aliases (#1011): Cc + Cf format controls +
 * Zl/Zp, mirroring the alias sanitizer — keep the ranges in sync
 * with it. Falls back when nothing survives stripping; storage and
 * matching stay raw.
 */
export function safeAliasText(value: unknown, fallback?: string): string {
  const cleaned = displayOf(value)
    .trim()
    .replace(
      /[\u0000-\u001f\u007f-\u009f\u00ad\u0600-\u0605\u061c\u06dd\u070f\u0890-\u0891\u08e2\u180e\u200b-\u200f\u2028\u2029\u202a-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb\u{110bd}\u{110cd}\u{13430}-\u{1343f}\u{1bca0}-\u{1bca3}\u{1d173}-\u{1d17a}\u{e0001}\u{e0020}-\u{e007f}]/gu,
      "",
    );
  if (cleaned === "") return fallback ?? "unknown-node";
  return [...cleaned].slice(0, 64).join("");
}

export function fmtSecs(value: unknown): string {
  const n = Number(value);
  if (!Number.isFinite(n) || n <= 0) return "\u2014";
  try {
    return new Date(n * 1000).toLocaleString();
  } catch {
    return "\u2014";
  }
}

export function attestationClass(attestation: unknown): AttestationClass {
  if (attestation === "verified" || attestation === "self") return "verified";
  if (attestation === "invalid" || attestation === "unknown_peer")
    return attestation;
  return "missing";
}

function provenanceOf(message: MailboxMessage): MailboxProvenance {
  return asRecord(message.provenance) ?? {};
}

export interface ProvenanceModel {
  peer: string;
  alias: string;
  tier: string;
  attestation: string;
  attestationCls: AttestationClass;
}

export function provenanceModel(message: MailboxMessage): ProvenanceModel {
  const p = provenanceOf(message);
  return {
    peer: textOf(p.peer, "unknown_peer"),
    alias: safeAliasText(textOf(p.alias, "\u2014"), "\u2014"),
    tier: textOf(p.tier, "\u2014"),
    attestation: textOf(p.attestation, "missing"),
    attestationCls: attestationClass(p.attestation),
  };
}

/**
 * Payload text: unwrap ONLY the canonical single-key `{"text": …}`
 * envelope (object form or JSON string form); multi-key objects and
 * non-string text keep the raw render so sibling fields stay visible.
 */
export function payloadText(message: MailboxMessage): string {
  const p = message.payload;
  if (p === undefined || p === null) return "(empty payload)";
  if (
    p !== null &&
    typeof p === "object" &&
    !Array.isArray(p) &&
    Object.keys(p).length === 1 &&
    typeof (p as Record<string, unknown>).text === "string"
  ) {
    return (p as Record<string, unknown>).text as string;
  }
  if (typeof p === "string") {
    try {
      const o = asRecord(JSON.parse(p));
      if (o && typeof o.text === "string" && Object.keys(o).length === 1) {
        return o.text;
      }
    } catch {
      // Plain-text payload: fall through to the raw string.
    }
    return p;
  }
  try {
    return JSON.stringify(p, null, 2);
  } catch {
    return String(p);
  }
}

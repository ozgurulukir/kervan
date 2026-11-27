/**
 * Workspace trust card protocol (Phase 2).
 *
 * The daemon refuses `initialize` with a structured `workspace_untrusted`
 * error only when its trust gate is ENABLED — shadow mode never blocks, so
 * the card is unreachable with default config. This module carries the two
 * pure decisions of the card flow so they are testable without a daemon:
 *
 * - recognizing the structured deny in an initialize error (the shared
 *   predicate from kervan-ipc), and
 * - parsing the operator's card choice with the SAFE DEFAULT: unknown,
 *   absent, or malformed input means deny (mirrors the Rust
 *   `parse_trust_choice`, where Enter/EOF/unknown all exit).
 */

import { isWorkspaceUntrustedError } from "kervan-ipc/trust";

export { isWorkspaceUntrustedError };
export type { WorkspaceUntrustedData } from "kervan-ipc/trust";
import type { WorkspaceUntrustedData } from "kervan-ipc/trust";

export interface TrustCardData {
  canonical_path?: string;
  path_sha256?: string;
  reason?: string;
  remediation?: string;
  message?: string;
  cwd?: string;
  session?: string;
}

/**
 * The frame that asks the operator to grant trust for a workspace, built from
 * the daemon's structured deny. Extracted from the connection handler (#741) so
 * the card's wire shape has one home.
 */
export function trustCardFrame(
  card: WorkspaceUntrustedData,
  canonicalPath: string,
  cwd: string,
  session: string,
): string {
  return JSON.stringify({
    type: "trustCard",
    data: {
      canonical_path: canonicalPath,
      path_sha256: card.path_sha256,
      reason: card.reason,
      remediation: card.remediation,
      message: `Workspace trust is required for ${canonicalPath}.`,
      cwd,
      session,
    } satisfies TrustCardData,
  });
}

/** Operator choice on the trust card. */
export type TrustChoice = "full" | "read-only" | "deny";

/**
 * Parse a browser `trustDecision` message. `null` = not a decision — the
 * card keeps waiting (malformed JSON and unrelated actions are ignored, not
 * interpreted). A well-formed `trustDecision` whose choice is unrecognized
 * resolves to `"deny"` — the safe default, never an accidental grant.
 */
export function parseTrustDecision(raw: unknown): TrustChoice | null {
  let msg: { action?: unknown; choice?: unknown };
  try {
    msg = JSON.parse(String(raw));
  } catch {
    return null;
  }
  if (msg?.action !== "trustDecision") return null;
  if (msg.choice === "full" || msg.choice === "read-only") return msg.choice;
  return "deny";
}

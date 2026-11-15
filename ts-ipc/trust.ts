/**
 * Workspace trust gate surface helpers shared by every TS client (Phase 2).
 *
 * The daemon refuses `initialize` with a structured `workspace_untrusted`
 * error when its trust gate is ENABLED and the client-supplied cwd is not
 * trusted (shadow mode never blocks, so this is unreachable with default
 * config). Chat gateways are deliberately fail-closed with a clear
 * operator-facing message and NO inline approval: reflexive taps on a
 * messaging surface are exactly the failure mode the gate exists to prevent.
 * The web gateway is the only interactive surface (it has an operator card).
 */

import { workspaceUntrustedRemediation } from "./cli/globalCommands.js";

export interface WorkspaceUntrustedData {
  code: "workspace_untrusted";
  canonical_path?: string;
  path_sha256?: string;
  reason?: string;
  remediation?: string;
}

/**
 * Recognize the daemon's structured `workspace_untrusted` error (JSON-RPC
 * error `data` member, propagated by IpcClient). `null` for every other
 * failure.
 */
export function isWorkspaceUntrustedError(
  err: unknown,
): WorkspaceUntrustedData | null {
  const data = (err as { data?: unknown } | null | undefined)?.data;
  if (
    data &&
    typeof data === "object" &&
    (data as { code?: unknown }).code === "workspace_untrusted"
  ) {
    return data as WorkspaceUntrustedData;
  }
  return null;
}

/**
 * Operator-facing fail-closed message: what happened, which workspace, and
 * the remediation an operator can actually run (`kervan trust add '<path>'` →
 * `kervan config reload`, both workspace-independent — #370). Rendered into
 * gateway logs and the chat error path for mid-run switches.
 */
export function workspaceUntrustedMessage(
  data: WorkspaceUntrustedData,
): string {
  const path = data.canonical_path || "(unknown path)";
  return (
    "Workspace trust gate: refusing to run in an untrusted workspace.\n" +
    `  workspace: ${path}\n` +
    "  remediation (in that workspace — these commands are not gated):\n" +
    workspaceUntrustedRemediation(path).join("\n")
  );
}

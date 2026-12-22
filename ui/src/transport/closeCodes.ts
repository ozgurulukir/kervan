/**
 * Close codes a retry cannot fix, and the remediation shown to the operator.
 *
 * Kept in lockstep with `kervan-web/src/ws_reject.rs` (pinned by
 * `closeCodes.test.ts` and the Rust `ws_reject_tests`). A `1000` close is terminal only when it
 * carries `QUIT_REASON`; a bare `1000` (proxy/network) stays reconnectable.
 */

export const CLOSE_SESSION_NOT_ALLOWED = 4401;
export const CLOSE_WORKSPACE_NOT_ALLOWED = 4403;
export const CLOSE_TRUST_DENIED = 4404;
export const CLOSE_DAEMON_INCOMPATIBLE = 4405;
export const CLOSE_QUIT = 1000;
export const CLOSE_RESTART = 1012;

export const QUIT_REASON = "Quit requested";
export const WORKSPACE_OUTSIDE_ROOTS_REASON =
  "workspace-not-allowed:outside-roots";
export const WORKSPACE_MISSING_REASON = "workspace-not-allowed:missing";
export const WORKSPACE_TRUST_CARD_REASON = "workspace-not-allowed:trust-card";
export const WORKSPACE_SENSITIVE_REASON = "workspace-not-allowed:sensitive";

export type CloseEntry = {
  label: string;
  hint: string;
  reasons?: readonly string[];
  byReason?: Readonly<Record<string, { label: string; hint: string }>>;
};

const WORKSPACE_HINT =
  "Recreate the folder, or allow its root on the host. Close the tab if the workspace is gone for good.";

export const TERMINAL_CLOSES: Readonly<Record<number, CloseEntry>> = {
  [CLOSE_QUIT]: {
    reasons: [QUIT_REASON],
    label: "Tab quit",
    hint: "Press Retry to reopen this workspace. Nothing reconnects it until you do.",
  },
  [CLOSE_SESSION_NOT_ALLOWED]: {
    label: "Session id rejected",
    hint: "Reopen the project from the list, or ask the host to share the home session.",
  },
  [CLOSE_WORKSPACE_NOT_ALLOWED]: {
    label: "Workspace not allowed",
    hint: WORKSPACE_HINT,
    byReason: {
      [WORKSPACE_OUTSIDE_ROOTS_REASON]: {
        label: "Workspace outside allowed roots",
        hint: "Allow its root via KERVAN_WEB_ALLOWED_ROOTS or web.allowed_roots and restart the web gateway, then click Retry.",
      },
      [WORKSPACE_MISSING_REASON]: {
        label: "Workspace folder missing",
        hint: "Recreate or restore the folder on the host and click Retry, or close the tab if the workspace is gone for good.",
      },
      [WORKSPACE_TRUST_CARD_REASON]: {
        label: "Workspace not validated",
        hint: "Allow its root on the host (or recreate the folder if deleted), then click Retry.",
      },
      [WORKSPACE_SENSITIVE_REASON]: {
        label: "Private directory",
        hint: "Hidden directories and the Kervan state root cannot be workspaces. Pick a normal project folder.",
      },
    },
  },
  [CLOSE_TRUST_DENIED]: {
    label: "Workspace trust denied",
    hint: "Grant it on the host with `kervan trust add <path>`, run `kervan config reload`, then click Retry.",
  },
  [CLOSE_DAEMON_INCOMPATIBLE]: {
    label: "Gateway/daemon mismatch",
    hint: "Restart the daemon on the host, then click Retry.",
  },
};

/** Resolve a close code + reason to its terminal entry, or `null` if transient. */
export function entryFor(code: number, reason = ""): CloseEntry | null {
  if (!Object.prototype.hasOwnProperty.call(TERMINAL_CLOSES, code)) return null;
  const entry = TERMINAL_CLOSES[code];
  if (!entry) return null;
  if (entry.reasons && !entry.reasons.includes(reason)) return null;
  if (
    entry.byReason &&
    Object.prototype.hasOwnProperty.call(entry.byReason, reason)
  ) {
    return entry.byReason[reason] ?? null;
  }
  // A legacy/unknown `workspace-not-allowed*` reason is root provenance; never
  // tell the operator to recreate a folder that exists (#952).
  if (entry.byReason && reason.startsWith("workspace-not-allowed")) {
    return entry.byReason[WORKSPACE_OUTSIDE_ROOTS_REASON] ?? null;
  }
  return entry;
}

export function classifyClose(
  code: number,
  reason = "",
): "terminal" | "transient" {
  return entryFor(code, reason) ? "terminal" : "transient";
}

export function labelFor(code: number, reason = ""): string {
  return entryFor(code, reason)?.label ?? "Connection refused";
}

export function hintFor(code: number, reason = ""): string {
  return entryFor(code, reason)?.hint ?? "";
}

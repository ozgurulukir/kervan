// Which close codes a retry cannot fix, and the one-line remediation.
//
// Split out of `reconnect.js` (#779 review) for the same reason `entryAuth.js`
// was: that file sat at the 300-line cap and the next honest fix had no room. It
// is pure data plus three pure lookups — no DOM, no socket, no state.
//
// The table MUST match the constants in `src/wsReject.ts`: that module's test
// enumerates its own `CLOSE_*` exports and asserts this bundle classifies every
// one of them correctly — terminal on the code alone, except `1000`, which is
// terminal only with its reason — so the two ends cannot drift apart in silence:
// the original bug was exactly two halves disagreeing about a close's meaning.
(function () {
  "use strict";

  /**
   * Every entry is a close a retry cannot fix: a refusal the OPERATOR can fix but
   * this tab cannot — a deleted workspace, a refused trust card, a session id the
   * gateway will keep rejecting, a daemon that cannot issue one — plus `/quit`,
   * which is the operator closing the tab themselves.
   *
   * `reason` is consulted by both narrowing forms: `reasons` limits an entry
   * to named wire reasons (`1000` needs it — a proxy hanging up also sends a
   * clean close, #783), and `byReason` selects a cause-specific entry (`4403`
   * has one per refusal cause). An entry with neither ignores the reason.
   * A `4403` reason that starts with `workspace-not-allowed` but names no
   * known cause falls to the outside-roots entry, not this base row (#952):
   * the bare legacy reason a half-upgraded gateway sends must never inherit
   * the "recreate the folder" hint for a folder that exists.
   *
   * The `hint` is the whole remediation — the row `reconnect.js` writes ends
   * there, so an entry that needs a caveat ("close the tab if it is gone for
   * good") carries it, and an entry it does not apply to does not inherit it.
   */
  const TERMINAL_CLOSES = {
    // `/quit` (`src/commands.ts`). The reason string is `QUIT_REASON` in
    // `src/wsReject.ts`; `wsReject.test.ts` asserts the two are the same string.
    1000: {
      reasons: ["Quit requested"],
      label: "Tab quit",
      hint: "Press Retry to reopen this workspace. Nothing reconnects it until you do.",
    },
    4401: {
      label: "Session id rejected",
      hint: "Reopen the project from the list, or ask the host to share the home session.",
    },
    4403: {
      label: "Workspace not allowed",
      hint: "Recreate the folder, or allow its root on the host. Close the tab if the workspace is gone for good.",
      byReason: {
        "workspace-not-allowed:outside-roots": {
          label: "Workspace outside allowed roots",
          hint: "Allow its root via KERVAN_WEB_ALLOWED_ROOTS or web.allowed_roots and restart the web gateway, then click Retry.",
        },
        "workspace-not-allowed:missing": {
          label: "Workspace folder missing",
          hint: "Recreate or restore the folder on the host and click Retry, or close the tab if the workspace is gone for good.",
        },
        "workspace-not-allowed:trust-card": {
          label: "Workspace not validated",
          hint: "Allow its root on the host (or recreate the folder if deleted), then click Retry.",
        },
        "workspace-not-allowed:sensitive": {
          label: "Private directory",
          hint: "Hidden directories and the Kervan state root cannot be workspaces. Pick a normal project folder.",
        },
      },
    },
    4404: {
      label: "Workspace trust denied",
      hint: "Grant it on the host with `kervan trust add <path>`, run `kervan config reload`, then click Retry.",
    },
    4405: {
      label: "Gateway/daemon mismatch",
      hint: "Restart the daemon on the host, then click Retry.",
    },
  };

  /**
   * The entry for this close, or null when a retry is the right answer. `reason`
   * is only consulted by an entry that names `reasons`.
   */
  function entryFor(code, reason) {
    const entry = Object.prototype.hasOwnProperty.call(TERMINAL_CLOSES, code)
      ? TERMINAL_CLOSES[code]
      : null;
    if (!entry) return null;
    if (entry.reasons && entry.reasons.indexOf(reason || "") === -1)
      return null;
    if (
      entry.byReason &&
      reason &&
      Object.prototype.hasOwnProperty.call(entry.byReason, reason)
    )
      return entry.byReason[reason];
    // Legacy/unknown `workspace-not-allowed*` reasons are root-scope provenance:
    // a long-running gateway half-upgraded in place (#952) serves the fresh
    // client bundle while still sending the pre-#937 bare reason, and the base
    // entry's "Recreate the folder" hint would then point an operator at a
    // folder that exists. Only the `:missing` reason may say that, so every
    // other prefix match falls to the "allow its root" entry.
    if (
      entry.byReason &&
      reason &&
      reason.indexOf("workspace-not-allowed") === 0
    )
      return entry.byReason["workspace-not-allowed:outside-roots"];
    return entry;
  }

  /**
   * `"terminal"` when a retry would only repeat the close; `"transient"` for
   * everything else a browser reports (a bare 1000, 1006 abnormal, 1012 restart,
   * 1013 later).
   */
  function classifyClose(code, reason) {
    return entryFor(code, reason) ? "terminal" : "transient";
  }

  /** The human label for a close, or the generic one for a transient. */
  function labelFor(code, reason) {
    const entry = entryFor(code, reason);
    return entry ? entry.label : "Connection refused";
  }

  /** The remediation for a close, or an empty string for a transient one. */
  function hintFor(code, reason) {
    const entry = entryFor(code, reason);
    return entry ? entry.hint : "";
  }

  window.KervanCloseCodes = { classifyClose, labelFor, hintFor };
})();

// Which gateway close codes a retry cannot fix, and the one-line remediation.
//
// Split out of `reconnect.js` (#779 review) for the same reason `entryAuth.js`
// was: that file sat at the 300-line cap and the next honest fix had no room. It
// is pure data plus two pure lookups — no DOM, no socket, no state.
//
// The table MUST match the constants in `src/wsReject.ts`: that module's test
// enumerates its own `CLOSE_*` exports and asserts this bundle classifies every
// one of them as terminal, so the two ends cannot drift apart in silence — the
// original bug was exactly two halves disagreeing about what a refusal means.
(function () {
  "use strict";

  /**
   * Every entry is a refusal the OPERATOR can fix but this tab cannot: a
   * deleted workspace, a refused trust card, a session id the gateway will keep
   * rejecting, a daemon that cannot issue one. Retrying repeats the refusal.
   */
  const TERMINAL_CLOSE_LABELS = {
    4401: {
      label: "Session id rejected",
      hint: "Reopen the project from the list, or ask the host to share the home session.",
    },
    4403: {
      label: "Workspace not allowed",
      hint: "Recreate the folder, or allow its root on the host.",
    },
    4404: {
      label: "Workspace trust denied",
      hint: "Grant it on the host with `kervan trust add <path>`, then click Retry.",
    },
    4405: {
      label: "Gateway/daemon mismatch",
      hint: "Restart the daemon on the host, then click Retry.",
    },
  };

  /**
   * `"terminal"` when a retry would only repeat the refusal; `"transient"` for
   * everything else a browser reports (1006 abnormal, 1012 restart, 1013 later).
   */
  function classifyClose(code) {
    return Object.prototype.hasOwnProperty.call(TERMINAL_CLOSE_LABELS, code)
      ? "terminal"
      : "transient";
  }

  /** The human label for a close code. */
  function labelFor(code) {
    const entry = TERMINAL_CLOSE_LABELS[code];
    return entry ? entry.label : "Connection refused";
  }

  /** The remediation for a close code, or an empty string for a transient one. */
  function hintFor(code) {
    const entry = TERMINAL_CLOSE_LABELS[code];
    return entry ? entry.hint : "";
  }

  window.KervanCloseCodes = {
    TERMINAL_CLOSE_LABELS,
    classifyClose,
    labelFor,
    hintFor,
  };
})();

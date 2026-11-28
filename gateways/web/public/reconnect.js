// Reconnect policy and entry-URL hygiene for the web gateway client.
//
// Two failures live here, both invisible until they bite:
//
//  1. **Unbounded reconnect.** The gateway can refuse a socket for a reason
//     that retrying cannot fix — a rotated token, the MAX_WS_CLIENTS ceiling —
//     and an exponential loop with a 15 s cap then hammers it forever while the
//     status line says "Reconnecting…". Attempts are now counted, jittered (a
//     daemon restart brings every tab back at once, and the gateway admits 32)
//     and, once exhausted, handed to the operator as a click-to-retry status.
//  2. **Token in the address bar** — scrubbing it and re-authenticating live in
//     `entryAuth.js`, which owns the session secret; this file owns the
//     connection state machine.
//
//  3. **A refusal retried forever (#779).** A refusal that lands *after* the
//     handshake still fires `onopen`, which is where the retry budget resets —
//     so a bare `close()` there let a tab with a deleted workspace retry it at
//     base delay indefinitely (18,755 upgrades in 16.7 h). Refusals now carry a
//     close code, `handleClose` classifies it, and a terminal code parks the tab.
//
// Kept out of app.js so the reconnect policy is one readable unit with its own
// tests, and because app.js sits at its file-length ratchet.
(function () {
  "use strict";

  /** Consecutive failures tolerated before the operator is asked. */
  const MAX_RECONNECT_ATTEMPTS = 8;

  /** The live click-to-retry control, if one is armed. Released before re-arming. */
  let releaseArmedControl = null;

  /**
   * Delay before the next attempt, or `null` when the budget is spent.
   * Jitter is ±20%: identical tabs must not arrive in the same millisecond.
   */
  function planReconnect(attempts, rand) {
    if (!(attempts >= 1)) return null;
    if (attempts > MAX_RECONNECT_ATTEMPTS) return null;
    const base = Math.min(15000, 1000 * Math.pow(1.5, attempts));
    const r = typeof rand === "function" ? rand() : Math.random();
    return { attempts, delayMs: Math.round(base * (0.8 + r * 0.4)) };
  }

  /**
   * Decide what a dropped socket does next. Returns the plan to schedule, or
   * `null` when the budget is spent and the operator has been asked instead.
   * `onRetry` re-arms the tab; `setStatus` is the tab's own status line.
   */
  function handleDrop(tab, opts) {
    tab.reconnectAttempts = (tab.reconnectAttempts || 0) + 1;
    const plan = planReconnect(tab.reconnectAttempts);
    if (!plan) {
      if (opts.isActive) offerManualReconnect(opts.onRetry);
      return null;
    }
    if (opts.isActive) {
      opts.setStatus(
        "Reconnecting in " + (plan.delayMs / 1000).toFixed(0) + "s…",
        "warning",
      );
    }
    return plan;
  }

  /**
   * Close codes the gateway sends when retrying cannot fix anything, with the
   * one-line remediation for each. Every entry is a refusal the OPERATOR can fix
   * but this tab cannot — a deleted workspace, a refused trust card, a denied
   * grant, an old daemon — which is why they park. Must match the constants in
   * `src/wsReject.ts`: that module's test parses this table, so the two ends
   * cannot drift apart again (#779).
   */
  const TERMINAL_CLOSE_LABELS = {
    4401: {
      label: "Session id rejected by the gateway",
      hint: "Only the shared home session may be requested; reopen the project from the list.",
    },
    4403: {
      label: "Workspace not allowed by the gateway",
      hint: "Recreate the workspace, or add it to the gateway's allowed roots, then click retry.",
    },
    4404: {
      label: "Workspace trust denied",
      hint: "Run `kervan trust add <path>` on the host, then click retry.",
    },
    4405: {
      label: "Gateway and daemon are incompatible",
      hint: "Update the daemon, then click retry.",
    },
  };

  /**
   * `"terminal"` when a retry would only repeat the refusal; `"transient"` for
   * everything else a browser reports (1006 abnormal, 1012 restart, 1013 retry
   * later) and for the gateway's own deliberate closes.
   */
  function classifyClose(code) {
    return Object.prototype.hasOwnProperty.call(TERMINAL_CLOSE_LABELS, code)
      ? "terminal"
      : "transient";
  }

  /**
   * Put a parked tab behind the status bar's retry control — the only way back
   * (an automatic retry would repeat the refusal, and `reviveIfDead` will not
   * re-open it). Returns whether a control reached the screen.
   */
  function armParkedRetry(tab, opts) {
    if (!tab.terminal) return false;
    const armed = offerManualReconnect(
      () => {
        tab.terminal = false;
        opts.onRetry();
      },
      labelFor(tab.terminal),
      opts.cwd,
    );
    // "Is there a control on screen", not "is the tab parked": false means the
    // caller must repaint the status line itself.
    return armed !== null;
  }

  /** The human label for a terminal close code. */
  function labelFor(code) {
    const entry = TERMINAL_CLOSE_LABELS[code];
    return entry ? entry.label : "Connection refused";
  }

  /**
   * A refusal that arrived after `onopen`, so `handleDrop`'s budget cannot
   * bound it. Park the tab: no retry, an explicit transcript row, and a
   * keyboard-reachable retry the operator must ask for. Returns null (no delay).
   */
  function handleTerminalClose(tab, opts) {
    const entry = TERMINAL_CLOSE_LABELS[opts.code];
    const label = labelFor(opts.code);
    tab.terminal = opts.code;
    tab.reconnectAttempts = 0;
    opts.addSystemMessage?.(
      "\u26D4 " +
        label +
        (opts.cwd ? " (" + opts.cwd + ")" : "") +
        " \u2014 this tab will not reconnect on its own. " +
        (entry ? entry.hint : "") +
        " Close the tab if the workspace is gone for good.",
    );
    // The park is persisted, not just remembered: a reload must not restore a
    // workspace the gateway has already refused (#779).
    opts.onParked?.(tab);
    // A background tab records the reason in its own transcript; its status
    // control is armed when `activateTab` brings the tab forward, so one tab's
    // refusal never takes over another tab's status line.
    if (!opts.isActive) return null;
    // Arm first: the control is the way out, and it repaints the status line
    // itself. The repaint below is only the fallback for a missing bar, and is
    // guarded because this runs inside an async handler — a throw here would
    // leave a parked tab with no control at all.
    if (!armParkedRetry(tab, opts))
      opts.setStatus?.(label + " \u2014 click to retry", "error");
    return null;
  }
  /**
   * Re-arm a tab whose budget ran out while it was in the background: it has
   * no socket and no timer, so activating it is the request to try again.
   * Returns whether a reconnect was started.
   */
  function reviveIfDead(tab, cwd, connectTab) {
    // 0 = CONNECTING, 1 = OPEN: a handshake in flight is not a dead tab, and
    // treating it as one restarts the handshake on every tab switch.
    const live = tab.ws && tab.ws.readyState <= 1;
    if (live || tab.reconnectTimer) return false;
    // A terminal refusal is not a dead tab: switching to it must not re-open
    // the handshake the gateway just refused (#779). A retry click clears it.
    if (tab.terminal) return false;
    tab.reconnectAttempts = 0;
    connectTab(cwd);
    return true;
  }
  /**
   * Turn the status bar into a one-shot retry control. Keyboard reachable:
   * a retry that only a mouse can trigger is a dead end for keyboard users.
   */
  function offerManualReconnect(onRetry, statusText, cwd) {
    // One control, one binding. Arming a second time (another activation of the
    // same parked tab, or a different tab's refusal) must REPLACE the previous
    // control: stacking listeners made one click fire N reconnects, and N grew
    // with every tab switch for the life of the page (#779 review).
    if (releaseArmedControl) releaseArmedControl();
    const bar = document.getElementById("status-bar");
    const text = document.getElementById("status-text");
    if (!bar || !text) return null;
    text.textContent = (statusText || "Disconnected") + " — click to retry";
    text.className = "error";
    bar.classList.add("status-retry");
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      if (releaseArmedControl === release) releaseArmedControl = null;
      window.removeEventListener("kervan:connected", onConnected);
      bar.removeEventListener("click", onClick);
      bar.removeEventListener("keydown", onKey);
      bar.classList.remove("status-retry");
      bar.removeAttribute("tabindex");
      bar.removeAttribute("role");
    };
    const retry = () => {
      release();
      onRetry();
    };
    const onClick = () => retry();
    const onKey = (evt) => {
      if (evt.key === "Enter" || evt.key === " ") {
        evt.preventDefault();
        retry();
      }
    };
    bar.setAttribute("tabindex", "0");
    bar.setAttribute("role", "button");
    bar.addEventListener("click", onClick);
    bar.addEventListener("keydown", onKey);
    // A socket that comes back by another route (a tab switch, another tab's
    // retry click) must not leave a live retry control on a connected page.
    // Scoped to `cwd` when the caller named one: a DIFFERENT tab reconnecting
    // must not disarm this tab's control and leave the bar reading "click to
    // retry" with nothing behind it (#779 review).
    const onConnected = (evt) => {
      const connectedCwd = evt && evt.detail ? evt.detail.cwd : undefined;
      if (cwd && connectedCwd && connectedCwd !== cwd) return;
      release();
    };
    window.addEventListener("kervan:connected", onConnected);
    releaseArmedControl = release;
    return release;
  }

  /**
   * Everything a closed socket does next, in one place: classify the code,
   * probe the cookie for a refused handshake, then plan a retry or park the tab.
   * Returns the plan to schedule, or null when nothing should be retried.
   *
   * `opts`: `{ isActive, cwd, setStatus, onRetry, addSystemMessage,
   *   stillCurrent }` — `stillCurrent()` re-checks that the socket that closed
   * is still the tab's socket, because the cookie probe awaits.
   */
  async function handleClose(tab, evt, opts) {
    const code = evt && typeof evt.code === "number" ? evt.code : 1006;
    if (classifyClose(code) === "terminal") {
      return handleTerminalClose(tab, {
        code,
        cwd: opts.cwd,
        isActive: opts.isActive,
        setStatus: opts.setStatus,
        onRetry: opts.onRetry,
        addSystemMessage: opts.addSystemMessage,
        onParked: opts.onParked,
      });
    }
    if (!tab.wsOpened && typeof fetch === "function") {
      // A refused handshake is unreadable to the page, so probe the
      // cookie-gated route: a dead or missing cookie gives up, anything else
      // retries.
      const probe = await fetch("/api/auth", {
        credentials: "same-origin",
      }).catch(() => null);
      // A newer connectTab may have replaced this socket while we probed; the
      // resumed handler must not touch the live tab.
      if (opts.stillCurrent && !opts.stillCurrent()) return null;
      const unauth = probe?.status === 401;
      if (unauth) {
        if (opts.isActive) {
          const onAuthRetry = () => {
            // A half-deploy without entryAuth.js cannot navigate to a fresh
            // cookie; keeping the control armed is the honest degradation.
            if (!window.KervanEntryAuth?.promptAndReauthenticate())
              armAuthRetry();
          };
          const armAuthRetry = () =>
            offerManualReconnect(onAuthRetry, "Auth failed");
          armAuthRetry();
        }
        return null;
      }
    }
    return handleDrop(tab, opts);
  }

  window.KervanReconnect = {
    MAX_RECONNECT_ATTEMPTS,
    planReconnect,
    handleDrop,
    classifyClose,
    labelFor,
    handleTerminalClose,
    armParkedRetry,
    handleClose,
    reviveIfDead,
    offerManualReconnect,
  };
})();

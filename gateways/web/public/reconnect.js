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
//     Classification reads the reason too: `/quit` is a clean `1000`, which on
//     its own means "retry" (#783).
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
      if (opts.isActive)
        offerManualReconnect(opts.onRetry, undefined, opts.cwd);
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

  // The close-code table and its lookups live in `closeCodes.js` (same reason
  // `entryAuth.js` exists): the connection state machine needs the room.
  //
  // A half-deploy that loses that bundle degrades ANNOUNCED, never silently and
  // never fatally (#779 review). Throwing here deleted `KervanReconnect`, and
  // with it parking, retrying and `reviveIfDead` — a page that reads "Connected"
  // while its socket is dead, with only the console as a witness. Treating every
  // close as terminal is the safe direction: it cannot storm the gateway, and the
  // row names the way out, which is a reload.
  const DEGRADED =
    "closeCodes.js did not load \u2014 reload the page, and if it still fails reopen the entry URL with a fresh token";
  const CC = window.KervanCloseCodes || {
    classifyClose: () => "terminal",
    labelFor: () => "Close codes unavailable",
    hintFor: () => DEGRADED + ".",
  };
  const { classifyClose, labelFor, hintFor } = CC;

  /**
   * Put a parked tab behind the status bar's retry control — the only way back.
   * Returns whether a control reached the screen.
   */
  function armParkedRetry(tab, opts) {
    // Released FIRST, even when this tab is not parked: `activateTab` calls this
    // on every switch, and a control left beside the text "Connected" is a live
    // button that spends a refused upgrade per press.
    if (releaseArmedControl) releaseArmedControl();
    if (!tab.terminal) return false;
    // "Is there a control on screen", not "is the tab parked": false means the
    // caller must repaint the status line itself.
    return (
      offerManualReconnect(
        () => {
          tab.terminal = false;
          tab.terminalReason = null;
          opts.onRetry();
        },
        labelFor(tab.terminal, tab.terminalReason),
        opts.cwd,
      ) !== null
    );
  }

  /**
   * A refusal — or `/quit` — that arrived after `onopen`, so `handleDrop`'s
   * budget cannot bound it. Park the tab: no retry, a transcript row, a retry
   * only the operator can ask for. Returns null — there is no delay to schedule.
   */
  function handleTerminalClose(tab, opts) {
    const label = labelFor(opts.code, opts.reason);
    tab.terminal = opts.code;
    // `1000` is terminal on its reason alone (#783), so the pair has to travel
    // together or `armParkedRetry` reads a bare code. Only consulted behind an
    // `if (!tab.terminal) return false`, so a stale reason — `connectTab` in
    // app.js un-parks without clearing this — is never read.
    tab.terminalReason = opts.reason ?? null;
    tab.reconnectAttempts = 0;
    // Recorded BEFORE the row is written: the park releases the tab's dead UI,
    // including a running turn's `aria-busy` — and a row appended into a muted
    // live region is a row no screen reader ever announces (#779 review).
    // The park is persisted, not just remembered: a reload must not restore a
    // workspace the gateway has already refused.
    opts.onParked?.(tab);
    opts.addSystemMessage?.(
      "\u26D4 " +
        label +
        (opts.cwd ? " (" + opts.cwd + ")" : "") +
        " \u2014 this tab will not reconnect on its own. " +
        hintFor(opts.code, opts.reason),
    );
    // A background tab records the reason in its own transcript; its status
    // control is armed when `activateTab` brings the tab forward, so one tab's
    // refusal never takes over another tab's status line.
    if (!opts.isActive) return null;
    // Arm first: the control is the way out, and it repaints the status line
    // itself. The repaint below is only the fallback for a missing bar, and is
    // guarded because this runs inside an async handler — a throw here would
    // leave a parked tab with no control at all.
    if (!armParkedRetry(tab, opts))
      opts.setStatus?.(label + " \u2014 not reconnecting", "error");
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
   * Offer a one-shot retry control beside the status line. A real `<button>`,
   * not `role="button"` on the bar: `#status-bar` is the PARENT of the
   * `role="status"` live region, and `button` makes its children presentational
   * — the announcement would then depend on AT ignoring that.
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
    // What the line said before, so a release can put it back: a released
    // control that leaves "click to retry" on screen is a dead binding, and the
    // operator clicks it forever (#779 review).
    const beforeText = text.textContent;
    const beforeClass = text.className;
    text.textContent = statusText || "Disconnected";
    text.className = "error";
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "status-retry";
    btn.textContent = "Retry";
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      if (releaseArmedControl === release) releaseArmedControl = null;
      window.removeEventListener("kervan:connected", onConnected);
      btn.remove();
      text.textContent = beforeText;
      text.className = beforeClass;
    };
    btn.addEventListener("click", () => {
      release();
      onRetry();
    });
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
    bar.appendChild(btn);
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
    // The reason rides the close frame (`CloseEvent.reason`) and is the second
    // half of the pair for `/quit`: a bare `1000` is transient, a `1000` saying
    // why it closed is a decision (#783).
    const reason = evt && typeof evt.reason === "string" ? evt.reason : "";
    if (classifyClose(code, reason) === "terminal") {
      return handleTerminalClose(tab, {
        code,
        reason,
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
            offerManualReconnect(onAuthRetry, "Auth failed", opts.cwd);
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
    handleTerminalClose,
    armParkedRetry,
    handleClose,
    reviveIfDead,
    offerManualReconnect,
  };
})();

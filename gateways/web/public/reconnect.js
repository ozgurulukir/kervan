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
//  2. **Token in the address bar.** The printed entry URL carries `?token=`,
//     so the session secret lands in browser history, in any screenshot, and
//     in whatever gets pasted into a chat. The entry document has already set
//     an HttpOnly session cookie by then, so the address-bar copy is pure
//     liability.
//
//  3. **A refusal retried forever (#779).** A gateway can refuse a socket
//     *after* the handshake: it opens, the error frame arrives, it closes. And
//     `onopen` is where the retry budget resets, so a bare `close()` there
//     zeroed the budget on every attempt and the exponential plan never
//     exhausted. A tab whose workspace no longer existed re-requested it at
//     base delay indefinitely (18,755 refused upgrades in 16.7 h). Refusals now
//     carry a close code, `handleClose` classifies it, and a terminal code
//     parks the tab behind a click-to-retry control instead.
//
// Kept out of app.js so the reconnect policy is one readable unit with its own
// tests, and because app.js sits at its file-length ratchet.
(function () {
  "use strict";

  /** Consecutive failures tolerated before the operator is asked. */
  const MAX_RECONNECT_ATTEMPTS = 8;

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
   * Close codes the gateway sends when retrying cannot fix anything. Must match
   * `CLOSE_SESSION_NOT_ALLOWED` / `CLOSE_WORKSPACE_NOT_ALLOWED` in
   * `src/wsReject.ts`; that module's test parses this table, so the two ends
   * cannot drift apart again (#779).
   */
  const TERMINAL_CLOSE_LABELS = {
    4401: "Auth rejected by the gateway",
    4403: "Workspace not allowed by the gateway",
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
   * Put a parked tab behind the status bar's retry control. The only way back:
   * an automatic retry would repeat the refusal, and `reviveIfDead` refuses to
   * re-open the handshake on a tab switch, so without this the tab is a dead
   * end. Returns whether the tab was parked.
   */
  function armParkedRetry(tab, opts) {
    if (!tab.terminal) return false;
    offerManualReconnect(() => {
      tab.terminal = false;
      opts.onRetry();
    }, TERMINAL_CLOSE_LABELS[tab.terminal] || "Connection refused");
    return true;
  }

  /**
   * A refusal that arrived after `onopen`, so `handleDrop`'s budget has already
   * been zeroed and cannot bound it. Park the tab: no retry, an explicit
   * transcript row, and a keyboard-reachable retry the operator must ask for.
   * Returns null because there is no delay to schedule.
   */
  function handleTerminalClose(tab, opts) {
    const label = TERMINAL_CLOSE_LABELS[opts.code] || "Connection refused";
    tab.terminal = opts.code;
    tab.reconnectAttempts = 0;
    opts.addSystemMessage?.(
      "\u26D4 " +
        label +
        (opts.cwd ? " (" + opts.cwd + ")" : "") +
        " \u2014 this tab will not reconnect on its own. " +
        "Fix it on the host, then click the status bar to retry.",
    );
    // A background tab records the reason in its own transcript; its status
    // control is armed when `activateTab` brings the tab forward, so one tab's
    // refusal never takes over another tab's status line.
    if (opts.isActive) {
      opts.setStatus(label + " \u2014 click to retry", "error");
      armParkedRetry(tab, opts);
    }
    return null;
  }

  /**
   * Prompt for a fresh token and navigate to `/?token=<entered>` so the entry
   * document sets the HttpOnly session cookie and reloads. Returns whether a
   * navigation was started.
   */
  function promptAndReauthenticate(loc) {
    const prompted = window.prompt(
      "Enter Kervan Web authentication token (from server startup terminal log):",
    );
    const token = prompted ? prompted.trim() : "";
    if (!token) return false;
    const targetLoc = loc || window.location;
    const url = new URL(targetLoc.href);
    url.searchParams.set("token", token);
    targetLoc.assign(url.pathname + url.search + url.hash);
    return true;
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

  /** Drop `?token=` from the address bar without reloading. Idempotent. */
  function stripTokenFromAddressBar(loc, hist) {
    try {
      const url = new URL((loc || window.location).href);
      if (!url.searchParams.has("token")) return false;
      url.searchParams.delete("token");
      (hist || window.history).replaceState(
        null,
        "",
        url.pathname + url.search + url.hash,
      );
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Turn the status bar into a one-shot retry control. Keyboard reachable:
   * a retry that only a mouse can trigger is a dead end for keyboard users.
   */
  function offerManualReconnect(onRetry, statusText) {
    const bar = document.getElementById("status-bar");
    const text = document.getElementById("status-text");
    if (!bar || !text) return () => {};
    text.textContent = (statusText || "Disconnected") + " — click to retry";
    text.className = "error";
    bar.classList.add("status-retry");
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      window.removeEventListener("kervan:connected", release);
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
    // retry click) must not leave a live retry control on a connected page:
    // two later exhaustions would stack two click listeners on one element.
    window.addEventListener("kervan:connected", release);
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
            if (!promptAndReauthenticate()) armAuthRetry();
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
    handleTerminalClose,
    armParkedRetry,
    handleClose,
    promptAndReauthenticate,
    reviveIfDead,
    stripTokenFromAddressBar,
    offerManualReconnect,
  };
})();

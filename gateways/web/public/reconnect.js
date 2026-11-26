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
//     in whatever gets pasted into a chat. The page has already copied it to
//     sessionStorage by then, so the address-bar copy is pure liability.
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
   * Resolve the session token: entry URL, then sessionStorage, then a prompt.
   * Whatever it finds is persisted and scrubbed from the address bar, so the
   * two halves of token hygiene live in one place.
   */
  function resolveToken() {
    let token = "";
    try {
      token = new URLSearchParams(window.location.search).get("token") || "";
    } catch {}
    if (!token) {
      try {
        token = sessionStorage.getItem("kervan_web_token") || "";
      } catch {}
    }
    if (!token) {
      const prompted = window.prompt(
        "Enter Kervan Web authentication token (from server startup terminal log):",
      );
      if (prompted && prompted.trim()) token = prompted.trim();
    }
    if (token) {
      try {
        sessionStorage.setItem("kervan_web_token", token);
      } catch {}
      stripTokenFromAddressBar();
    }
    return token;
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

  window.KervanReconnect = {
    MAX_RECONNECT_ATTEMPTS,
    planReconnect,
    handleDrop,
    resolveToken,
    reviveIfDead,
    stripTokenFromAddressBar,
    offerManualReconnect,
  };
})();

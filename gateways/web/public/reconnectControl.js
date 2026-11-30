// The one click-to-retry control a parked tab exposes — and nothing else.
//
// Split out of `reconnect.js` (#781): that file held two jobs — the connection
// state machine (what a close means, whether to retry, when to park) and the DOM
// protocol of the retry control (create, bind, replace, release). Every bug the
// #779 review rounds found lived in the second half: a second arm stacking
// listeners until one click fired N reconnects, a release that left "click to
// retry" on screen with nothing behind it, another tab's reconnect disarming
// this tab's control. One owner, one piece of state (`armed`), its own tests.
//
// `#782` is the reason the seam is here rather than at app.js: the park's retry
// affordance is gaining a second surface (the transcript row, which is visible
// when the sidebar is off-canvas), and "exactly one control is live" has to be
// enforced in one place instead of inlined into a file at its length ratchet.
//
// A real `<button>`, never `role="button"` on the bar: `#status-bar` is the
// PARENT of the `role="status"` live region, and `button` makes its children
// presentational — the announcement would then depend on AT ignoring that.
(function () {
  "use strict";

  /** The control on screen, as its own disarm closure. */
  let armed = null;

  /**
   * Drop whatever control is on screen and put the status line back to what it
   * said before arming. Idempotent and safe with nothing armed — `activateTab`
   * calls this on every switch, and a control left beside the text "Connected"
   * is a live button that spends a refused upgrade per press.
   */
  function release() {
    if (armed) armed();
  }

  /**
   * Offer a one-shot retry control beside the status line. `onRetry` runs after
   * the control has disarmed itself, so a click can never leave a dead binding.
   * `statusText` replaces the line (default "Disconnected"), and `cwd` scopes
   * the automatic release to the tab that reconnected. `rowEl`, when given, gets
   * a second button in the transcript (#782) — the surface that stays visible
   * when the sidebar is off-canvas on a phone. Both buttons share ONE disarm
   * closure, so exactly one control is live and pressing either spends both.
   * Returns the disarm closure, or `null` when the page has no status bar.
   */
  function offer(onRetry, statusText, cwd, rowEl) {
    // One control, one binding. Arming a second time (another activation of the
    // same parked tab, or a different tab's refusal) must REPLACE the previous
    // control: stacking listeners made one click fire N reconnects, and N grew
    // with every tab switch for the life of the page (#779 review).
    release();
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
    // The phone surface (#782): the status bar lives inside the sidebar, which is
    // `visibility:hidden` off-canvas below the breakpoint. A real button in the
    // park row is reachable there; CSS shows one surface per layout, and the
    // shared `disarm` below keeps them from ever becoming two live controls.
    let rowBtn = null;
    if (rowEl && typeof rowEl.appendChild === "function") {
      rowBtn = document.createElement("button");
      rowBtn.type = "button";
      rowBtn.className = "msg-retry";
      rowBtn.textContent = "Retry";
    }
    let released = false;
    const disarm = () => {
      // The latch is the whole guard: every path in here (a click, the
      // listener, a newer arm releasing this one) is at most once, and a second
      // call would repaint the bar with a `beforeText` that is now a frame late.
      if (released) return;
      released = true;
      // No `armed === disarm` comparison (#789 reviews found it unreachable):
      // the latch above makes each control disarm at most once, and arming
      // releases the previous control before installing the replacement, so this
      // cannot clear a newer one.
      armed = null;
      window.removeEventListener("kervan:connected", onConnected);
      btn.remove();
      if (rowBtn) rowBtn.remove();
      text.textContent = beforeText;
      text.className = beforeClass;
    };
    const onPress = () => {
      disarm();
      onRetry();
    };
    btn.addEventListener("click", onPress);
    if (rowBtn) rowBtn.addEventListener("click", onPress);
    // A socket that comes back by another route (a tab switch, another tab's
    // retry click) must not leave a live retry control on a connected page.
    // Scoped to `cwd` when the caller named one: a DIFFERENT tab reconnecting
    // must not disarm this tab's control and leave the bar reading "click to
    // retry" with nothing behind it (#779 review).
    const onConnected = (evt) => {
      const connectedCwd = evt && evt.detail ? evt.detail.cwd : undefined;
      if (cwd && connectedCwd && connectedCwd !== cwd) return;
      disarm();
    };
    window.addEventListener("kervan:connected", onConnected);
    bar.appendChild(btn);
    if (rowBtn) rowEl.appendChild(rowBtn);
    armed = disarm;
    return disarm;
  }

  window.KervanReconnectControl = { offer, release };
})();

/**
 * The bounded transcript window (#721).
 *
 * `#714`'s operator decision is that the UI keeps a bounded window and
 * `kervan history` stays the archive, so this drops the oldest `.msg` rows and
 * leaves one marker pointing at the History panel. It never removes the message
 * being streamed or one that owns a pending tool call, and it compensates
 * `scrollTop` when the operator is reading further up, so a trim cannot move the
 * text under their eyes.
 *
 * It lives in its own file, loaded before `app.js` by `index.html`, because the
 * alternative — a helper inside `app.js` — cannot be called from a test: `app.js`
 * needs a live websocket and takes the document down when evaluated.
 *
 * The cap is best-effort, not a hard bound: rows the caller protects through
 * `keep` (the row being streamed, one that contains a pending tool call) stay
 * even while the container is over its limit, and the next append after they are
 * released trims the excess.
 */
(function () {
  "use strict";

  /** Message rows kept per tab. The daemon/session count is unaffected. */
  const MAX_TRANSCRIPT_MESSAGES = 300;

  /** Class of the "older messages were dropped" marker. */
  const TRIMMED_CLASS = "transcript-trimmed";

  /**
   * Default band, in pixels, within which the view is treated as "live". Callers
   * that already own a stick threshold pass their own so one page has one number.
   */
  const NEAR_BOTTOM_PX = 48;

  /** Top-level message rows of a transcript container, in DOM order. */
  function messageRows(container) {
    const rows = [];
    for (const child of container.children) {
      if (child.classList && child.classList.contains("msg")) rows.push(child);
    }
    return rows;
  }

  /**
   * The marker that tells the operator where the dropped rows went. It is not a
   * `.msg`, so it can never itself be trimmed. The button is only rendered when
   * the caller supplies a handler — a control that does nothing is worse than no
   * control.
   */
  function ensureTrimMarker(container, onOpenHistory) {
    const first = container.firstElementChild;
    if (first && first.classList.contains(TRIMMED_CLASS)) return first;
    const marker = container.ownerDocument.createElement("div");
    marker.className = TRIMMED_CLASS;
    marker.setAttribute("role", "note");
    // The transcript container is the live region (a11y.js stamps `role="log"`
    // on it), so inserting this note would be announced as a message, and its
    // button would join the transcript's tab order as if it were content.
    marker.setAttribute("aria-live", "off");
    marker.textContent = "Earlier messages are not kept in this window. ";
    if (typeof onOpenHistory === "function") {
      const button = container.ownerDocument.createElement("button");
      button.type = "button";
      button.className = "transcript-trimmed-open";
      button.textContent = "Open History";
      button.addEventListener("click", onOpenHistory);
      marker.appendChild(button);
    }
    container.insertBefore(marker, container.firstChild);
    return marker;
  }

  /**
   * Trim a transcript to its bounded window.
   *
   * @param {object} options
   * @param {Element} options.container the per-tab `.tab-messages`
   * @param {number} [options.limit] rows to keep
   * @param {(el: Element) => boolean} [options.keep] rows that must survive
   * @param {number} [options.nearBottomPx] band within which the view is "live"
   * @param {() => void} [options.onOpenHistory] handler for the marker's button
   * @returns {number} rows removed
   */
  function capTranscript(options) {
    const opts = options || {};
    const container = opts.container;
    if (!container) return 0;
    const limit = opts.limit > 0 ? opts.limit : MAX_TRANSCRIPT_MESSAGES;
    const keep = typeof opts.keep === "function" ? opts.keep : () => false;
    const nearBottomPx =
      opts.nearBottomPx > 0 ? opts.nearBottomPx : NEAR_BOTTOM_PX;
    const rows = messageRows(container);
    if (rows.length <= limit) return 0;

    // Proximity is measured BEFORE mutating: at the bottom the browser pins the
    // view itself when content above is removed, and compensating there would
    // instead push the newest message out of sight.
    const atBottom =
      container.scrollHeight - container.scrollTop - container.clientHeight <=
      nearBottomPx;
    const beforeHeight = container.scrollHeight;

    let remaining = rows.length - limit;
    let removed = 0;
    for (const row of rows) {
      if (remaining === 0) break;
      if (keep(row)) continue;
      row.remove();
      remaining -= 1;
      removed += 1;
    }
    if (!removed) return 0;

    if (!atBottom) {
      const shrunk = beforeHeight - container.scrollHeight;
      if (shrunk > 0)
        container.scrollTop = Math.max(0, container.scrollTop - shrunk);
    }
    ensureTrimMarker(container, opts.onOpenHistory);
    return removed;
  }

  window.KervanTabs = {
    MAX_TRANSCRIPT_MESSAGES,
    TRIMMED_CLASS,
    capTranscript,
    ensureTrimMarker,
  };
})();

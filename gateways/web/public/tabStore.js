/**
 * Tab persistence and the bounded transcript window (#721).
 *
 * Two jobs that were previously inside `app.js`'s `activateTab`, where they
 * could not be called or tested:
 *
 * 1. `localStorage` persistence of the open tabs. `app.js` used to re-assign
 *    `renderTabBar` from inside `activateTab` on every activation, so each
 *    activation wrapped the previous wrapper: after four tabs, one render wrote
 *    `localStorage` four times through a closure chain that only grew. Here the
 *    save is a plain function the caller invokes once per mutation.
 *
 * 2. Trimming a transcript to a bounded window. `#714`'s operator decision is
 *    that the UI keeps a bounded window and `kervan history` stays the archive,
 *    so this drops the oldest `.msg` rows and leaves one marker pointing at the
 *    History panel. It never removes the message being streamed or one that owns
 *    a pending tool call, and it compensates `scrollTop` when the operator is
 *    reading further up, so a trim cannot move the text under their eyes.
 *
 * Loaded before `app.js` by `index.html`; exposed as `window.KervanTabs`.
 */
(function () {
  "use strict";

  /** `localStorage` key; the shape read back on load is `{tabs, active}`. */
  const STORAGE_KEY = "kervan-tabs";

  /** Message rows kept per tab. The daemon/session count is unaffected. */
  const MAX_TRANSCRIPT_MESSAGES = 300;

  /** Class of the "older messages were dropped" marker. */
  const TRIMMED_CLASS = "transcript-trimmed";

  /** Within this many pixels of the bottom, the view is treated as "live". */
  const NEAR_BOTTOM_PX = 48;

  /**
   * The payload persisted for the next page load.
   * @param {{cwd: string, label?: string}[]} openTabs
   * @param {string|null} active
   */
  function serializeTabs(openTabs, active) {
    return { tabs: Array.isArray(openTabs) ? openTabs : [], active: active };
  }

  /**
   * Persist the open tabs. Returns whether the write happened — a private-mode
   * or full-quota `localStorage` throws on `setItem`, and losing the tab list is
   * not a reason to take the page down.
   *
   * @param {{cwd: string, label?: string}[]} openTabs
   * @param {string|null} active
   * @param {Storage} storage
   */
  function saveTabState(openTabs, active, storage) {
    if (!storage) return false;
    try {
      storage.setItem(
        STORAGE_KEY,
        JSON.stringify(serializeTabs(openTabs, active)),
      );
      return true;
    } catch (e) {
      return false;
    }
  }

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
   * @param {() => void} [options.onOpenHistory] handler for the marker's button
   * @returns {number} rows removed
   */
  function capTranscript(options) {
    const opts = options || {};
    const container = opts.container;
    if (!container) return 0;
    const limit = opts.limit > 0 ? opts.limit : MAX_TRANSCRIPT_MESSAGES;
    const keep = typeof opts.keep === "function" ? opts.keep : () => false;
    const rows = messageRows(container);
    if (rows.length <= limit) return 0;

    // Proximity is measured BEFORE mutating: at the bottom the browser pins the
    // view itself when content above is removed, and compensating there would
    // instead push the newest message out of sight.
    const atBottom =
      container.scrollHeight - container.scrollTop - container.clientHeight <=
      NEAR_BOTTOM_PX;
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
    STORAGE_KEY,
    MAX_TRANSCRIPT_MESSAGES,
    TRIMMED_CLASS,
    serializeTabs,
    saveTabState,
    capTranscript,
    ensureTrimMarker,
  };
})();

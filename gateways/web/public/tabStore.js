/**
 * The bounded transcript window (#721).
 *
 * `#714`'s operator decision is that the UI keeps a bounded window and the
 * session history stays the record (there is no `kervan history` command; the
 * History panel's `talkTail` view is what the marker points at), so this drops
 * the oldest `.msg` rows and leaves one marker. It never removes the message
 * being streamed or one that owns a pending tool call, and it corrects the
 * scroll position when the operator is reading further up, so a trim cannot move
 * the text under their eyes.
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
   * Move the transcript to `top` without animating and without failing a render.
   * `scrollTo` with an explicit `instant`, not `scrollTop =`: the container sets
   * `scroll-behavior: smooth`, so an assignment animates the correction and the
   * text still travels for the length of the animation — the one thing a
   * correction exists to prevent. The `catch` is not defensive noise: the DOM is
   * already trimmed here, and a rejected option must not abandon a caller that is
   * mid-render (and, on a send, mid-submit).
   */
  function scrollTranscript(container, top) {
    try {
      container.scrollTo({ top, behavior: "instant" });
    } catch {
      // see above: cosmetic, and too late to matter
    }
  }

  /** The marker's "Open History" control. */
  function historyButton(container, onOpenHistory) {
    const button = container.ownerDocument.createElement("button");
    button.type = "button";
    button.className = "transcript-trimmed-open";
    button.textContent = "Open History";
    button.addEventListener("click", onOpenHistory);
    return button;
  }

  /**
   * The marker that tells the operator where the dropped rows went. It is not a
   * `.msg`, so it can never itself be trimmed. The button is only rendered when
   * the caller supplies a handler — a control that does nothing is worse than no
   * control.
   */
  function ensureTrimMarker(container, onOpenHistory) {
    // Identity, not position: a later author who prepends anything to the
    // transcript (a banner, a divider) must not turn the next trim into a
    // second marker.
    let marker = null;
    for (const child of container.children) {
      if (child.classList.contains(TRIMMED_CLASS)) {
        marker = child;
        break;
      }
    }
    const wantsButton = typeof onOpenHistory === "function";
    if (marker) {
      // A marker created by a caller that passed no handler can still gain one:
      // a note with no way back is worse than no note.
      if (wantsButton && !marker.querySelector("button"))
        marker.appendChild(historyButton(container, onOpenHistory));
      return marker;
    }
    marker = container.ownerDocument.createElement("div");
    marker.className = TRIMMED_CLASS;
    marker.setAttribute("role", "note");
    // The transcript container is the live region (a11y.js stamps `role="log"`
    // on it), so without this the note is announced as a message every time it
    // appears. It is chrome, not conversation. Its button is a real control and
    // deliberately does join the container's focus order.
    marker.setAttribute("aria-live", "off");
    marker.textContent = "Earlier messages are not kept in this window. ";
    if (wantsButton)
      marker.appendChild(historyButton(container, onOpenHistory));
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
    // Both sampled BEFORE a single row goes: `scrollHeight` is the yardstick for
    // the shrink, and `scrollTop` must be sampled here too, because the browser
    // clamps it to the new scroll range the moment content above is removed —
    // reading it afterwards and subtracting the shrink again moves the reader twice.
    const beforeHeight = container.scrollHeight;
    const beforeTop = container.scrollTop;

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

    // The marker goes in BEFORE the shrink is measured: it sits above the
    // viewport too, so leaving its height out of `shrunk` would move the reading
    // position by the marker's own height on the first trim.
    ensureTrimMarker(container, opts.onOpenHistory);

    // A live view follows the newest row. The browser's clamp usually lands it
    // there by itself, but only when the eviction is bigger than the distance the
    // reader was from the bottom — inside the band with a small eviction it does
    // not, and the view silently drifts. One explicit pin covers both.
    const afterHeight = container.scrollHeight;
    if (atBottom) {
      if (afterHeight !== beforeHeight)
        scrollTranscript(container, afterHeight);
    } else {
      const shrunk = beforeHeight - afterHeight;
      // `!== 0`, not `> 0`: on a tab's first trim the marker can be taller than a
      // short evicted row, so the content below moved *down* and needs the same
      // correction with the opposite sign.
      if (shrunk !== 0)
        scrollTranscript(container, Math.max(0, beforeTop - shrunk));
    }
    return removed;
  }

  const STORAGE_KEY = "kervan-tabs";
  const DEFAULT_MAX_TABS = 5;

  /**
   * Persist open tabs and active cwd to storage (#723).
   *
   * @param {Storage|null|undefined} storage
   * @param {Iterable<[string, { label?: string }]>|Array<{ cwd: string, label?: string }>} entries
   * @param {string|null} active
   */
  function savePersistedTabs(storage, entries, active) {
    if (!storage || typeof storage.setItem !== "function") return;
    const tabs = [];
    const seen = new Set();
    for (const item of entries || []) {
      const cwd = Array.isArray(item) ? item[0] : item?.cwd;
      const label = Array.isArray(item) ? item[1]?.label : item?.label;
      if (typeof cwd !== "string" || !cwd || cwd === "__default__") continue;
      if (seen.has(cwd)) continue;
      seen.add(cwd);
      tabs.push({ cwd, label: typeof label === "string" ? label : "" });
    }
    try {
      storage.setItem(
        STORAGE_KEY,
        JSON.stringify({
          tabs,
          active: typeof active === "string" ? active : null,
        }),
      );
    } catch {
      // Private browsing / quota errors must not break tab operations.
    }
  }

  /**
   * Read and validate persisted tabs from storage (#723).
   * Tolerates malformed JSON or wrong shapes, deduplicates cwds, caps at
   * `maxTabs` (default 5), and resolves `active` (falling back to the last
   * restored tab if `active` is null or unknown).
   *
   * @param {Storage|null|undefined} storage
   * @param {number} [maxTabs=5]
   * @returns {{ tabs: Array<{ cwd: string, label: string }>, active: string } | null}
   */
  function loadPersistedTabs(storage, maxTabs) {
    if (!storage || typeof storage.getItem !== "function") return null;
    const cap =
      typeof maxTabs === "number" && maxTabs > 0 ? maxTabs : DEFAULT_MAX_TABS;
    let parsed;
    try {
      const raw = storage.getItem(STORAGE_KEY);
      if (!raw) return null;
      parsed = JSON.parse(raw);
    } catch {
      return null;
    }
    if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.tabs)) {
      return null;
    }
    const tabs = [];
    const seen = new Set();
    for (const entry of parsed.tabs) {
      if (tabs.length >= cap) break;
      if (!entry || typeof entry !== "object") continue;
      const cwd = typeof entry.cwd === "string" ? entry.cwd.trim() : "";
      if (!cwd || cwd === "__default__" || seen.has(cwd)) continue;
      seen.add(cwd);
      const label =
        typeof entry.label === "string" && entry.label.trim()
          ? entry.label.trim()
          : cwd.split("/").pop() || cwd;
      tabs.push({ cwd, label });
    }
    if (!tabs.length) return null;
    const rawActive =
      typeof parsed.active === "string" ? parsed.active.trim() : "";
    const active = seen.has(rawActive) ? rawActive : tabs[tabs.length - 1].cwd;
    return { tabs, active };
  }

  window.KervanTabs = { capTranscript, savePersistedTabs, loadPersistedTabs };
})();

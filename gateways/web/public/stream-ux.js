// ═══════════════════════════════════════════════════════════════
// StreamUX — pure logic for the web stream-UX behaviors.
//
// Kept DOM-free on purpose so the exact same file that the browser
// loads as a classic script can be unit-tested under node:test by
// evaluating it with a stub `window` (see src/streamUx.test.ts).
//
// Exposed as `window.StreamUX`:
//   - STREAM_STICK_THRESHOLD_PX  stick-to-bottom proximity threshold
//   - bottomGap(el)              distance from the scroll container's bottom edge
//   - isNearBottom(el, threshold)
//   - createRenderScheduler(scheduleFrame)  rAF-coalescing scheduler
//   - findSettleIndex(text)      fence-aware markdown settle boundary
//
// Source: docs/history/web-ui-polish-shortlist-2026-10-12.md items 1-2.
// ═══════════════════════════════════════════════════════════════
(function StreamUXModule(window) {
  "use strict";

  // Reader is considered "at the bottom" when within this many px
  // of the scroll edge (shortlist item 1 sketch).
  var STREAM_STICK_THRESHOLD_PX = 96;

  // Distance between the visible bottom edge and the content end.
  function bottomGap(el) {
    return el.scrollHeight - el.scrollTop - el.clientHeight;
  }

  function isNearBottom(el, threshold) {
    if (!el) return true;
    var t =
      typeof threshold === "number" ? threshold : STREAM_STICK_THRESHOLD_PX;
    return bottomGap(el) <= t;
  }

  // ── rAF-coalescing scheduler (shortlist item 2) ──
  // At most one frame in flight; the latest requested run wins;
  // flush() executes the pending run synchronously (once) and the
  // already-queued frame callback becomes a no-op. `scheduleFrame`
  // is injected so tests can drive it with a fake rAF.
  function createRenderScheduler(scheduleFrame) {
    var pendingRun = null;
    var frameQueued = false;

    function fire() {
      frameQueued = false;
      var run = pendingRun;
      pendingRun = null;
      if (run) run();
    }

    return {
      get pending() {
        return frameQueued;
      },
      request: function (run) {
        pendingRun = run; // latest wins, same frame
        if (!frameQueued) {
          frameQueued = true;
          scheduleFrame(fire);
        }
      },
      // Run any pending work synchronously. Returns true if it ran.
      // The queued frame callback will find nothing to do afterwards.
      flush: function () {
        if (!frameQueued) return false;
        frameQueued = false;
        var run = pendingRun;
        pendingRun = null;
        if (run) run();
        return true;
      },
      cancel: function () {
        frameQueued = false;
        pendingRun = null;
      },
    };
  }

  // ── Fence-aware markdown settle boundary (shortlist item 2) ──
  // Streaming text is rendered incrementally: everything before the
  // last blank line that sits OUTSIDE a fenced code block is
  // "settled" — it can be parsed once and never touched again. The
  // remainder (the open paragraph and/or the still-open code fence)
  // is the per-frame "tail".
  //
  // Returns the character index just past the settle boundary
  // (0 = nothing settled yet, text.length = everything settled).
  function findSettleIndex(text) {
    var settle = 0;
    var idx = 0;
    var fence = null; // "```" or "~~~" while inside an open fence
    while (idx <= text.length) {
      var nl = text.indexOf("\n", idx);
      var end = nl === -1 ? text.length : nl;
      var line = text.slice(idx, end);
      var lead = line.length - line.trimStart().length; // leading spaces
      var body = fence ? null : line.slice(lead);
      if (
        !fence &&
        lead <= 3 &&
        (body.indexOf("```") === 0 || body.indexOf("~~~") === 0)
      ) {
        fence = body.slice(0, 3);
      } else if (fence && lead <= 3 && line.slice(lead).indexOf(fence) === 0) {
        // CommonMark closing fence: marker followed by spaces only
        var rest = line.slice(lead + 3);
        if (rest.trim() === "") fence = null;
      } else if (!fence && nl !== -1 && line.trim() === "") {
        // Blank line outside any fence → safe settle boundary. A blank
        // line must be newline-terminated: the empty remainder after a
        // trailing "\n" (nl === -1) is the still-open next line, not a
        // blank line (CommonMark: a single newline leaves the paragraph
        // open — a soft break, not a boundary).
        settle = nl + 1;
      }
      if (nl === -1) break;
      idx = nl + 1;
    }
    return settle;
  }

  window.StreamUX = {
    STREAM_STICK_THRESHOLD_PX: STREAM_STICK_THRESHOLD_PX,
    bottomGap: bottomGap,
    isNearBottom: isNearBottom,
    createRenderScheduler: createRenderScheduler,
    findSettleIndex: findSettleIndex,
  };
})(typeof window !== "undefined" ? window : globalThis);

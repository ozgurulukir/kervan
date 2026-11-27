/**
 * Per-tab turn lifecycle helpers (#726, #725).
 *
 * Keeps transcript capping, pending-tool retirement, turn reset, refused-submit
 * release, and transcript clearing in one self-contained module that can be
 * tested directly in jsdom without booting `app.js`.
 */
(function () {
  "use strict";

  /**
   * Mark an optimistically-appended user row as unsent so a refused submit
   * never leaves the prompt looking delivered (#725).
   */
  function markUserRowUnsent(el, message) {
    if (!el || !el.classList) return;
    el.classList.add("msg-unsent");
    if (el.querySelector(".msg-unsent-note")) return;
    const note = el.ownerDocument.createElement("div");
    note.className = "msg-unsent-note";
    note.textContent = "\u26A0 Not sent \u2014 " + (message || "refused");
    el.appendChild(note);
  }

  /**
   * Put a refused prompt back without eating what the operator typed while the
   * refusal was in flight (#741 review): the draft stays first, the refused
   * prompt goes below it, and an empty composer just gets the prompt.
   *
   * @param {string} draft what the composer holds now
   * @param {string} refused the prompt the daemon never accepted
   * @returns {string} what the composer should hold
   */
  function mergeComposer(draft, refused) {
    const kept = typeof draft === "string" ? draft.trim() : "";
    if (!kept) return refused;
    if (!refused) return draft;
    return kept + "\n\n" + refused;
  }

  /**
   * The composer is ONE element for the whole page, so the text has to be moved
   * between tabs by hand (#741). The outgoing tab keeps exactly what the box
   * holds — including nothing, because an emptied box is what the operator has
   * now, and keeping the old draft resurrects an already-sent prompt.
   *
   * @param {object|null} from the tab being left
   * @param {object} to the tab being shown
   * @param {string} text what the composer holds
   * @returns {string|null} the text to show, or null when nothing changes
   */
  function switchDraft(from, to, text) {
    if (from === to) return null;
    if (from) from.draft = text;
    return to.draft || "";
  }

  /**
   * A closed tab's unsent text joins the draft of the tab that takes over,
   * rather than replacing it. `activateTab` then restores the result.
   *
   * @param {object|null} to the tab taking over
   * @param {string} text what the composer held
   */
  function inheritDraft(to, text) {
    if (!to || !text) return;
    if (to.draft && to.draft.trim() === text.trim()) return;
    to.draft = mergeComposer(to.draft, text);
  }

  /**
   * @param {object} deps
   * @param {() => object} deps.getActiveState
   * @param {() => Element} deps.getActiveMsgEl
   * @param {(busy: boolean) => void} deps.setBusy
   * @param {(html: string) => void} deps.addSystemMessage
   * @param {(text: string, cls?: string) => void} deps.setStatus
   * @param {(s: object) => void} deps.clearStreamAffordances
   * @param {(s: string) => string} deps.esc
   * @param {(text: string) => void} [deps.restoreComposerText] Puts a refused
   *   prompt back where the operator typed it (#741).
   * @param {(opts: object) => number} [deps.capTranscript]
   * @param {number} [deps.streamStickThresholdPx]
   * @param {() => void} [deps.onOpenHistory]
   */
  function create(deps) {
    const {
      getActiveState,
      getActiveMsgEl,
      setBusy,
      addSystemMessage,
      setStatus,
      clearStreamAffordances,
      esc,
      restoreComposerText,
      capTranscript,
      streamStickThresholdPx,
      onOpenHistory,
    } = deps;

    function capTranscriptFor(tab) {
      if (!tab) return 0;
      const pending = [...tab.state.pendingTools.values()];
      const cap =
        typeof capTranscript === "function"
          ? capTranscript
          : window.KervanTabs?.capTranscript;
      if (typeof cap !== "function") return 0;
      return (
        cap({
          container: tab.msgEl,
          keep: (row) =>
            row === tab.state.currentAssistantEl ||
            pending.some((tool) => tool && tool.el && row.contains(tool.el)),
          nearBottomPx: streamStickThresholdPx,
          onOpenHistory,
        }) ?? 0
      );
    }

    function retirePendingTools(s, label) {
      if (!s.pendingTools) return;
      for (const tool of s.pendingTools.values()) {
        const body = tool?.el?.querySelector(".tool-body");
        if (!body) continue;
        body.className = "tool-body tool-result-err";
        body.textContent = "\u2717 " + label;
      }
      s.pendingTools.clear();
    }

    function resetTurnState(s, label) {
      clearStreamAffordances(s);
      s.currentText = "";
      s.thinkingText = "";
      s._thinkingEl = null;
      s._currentTextEl = null;
      s.isStreaming = false;
      s.toolCount = 0;
      s.loopNum = 0;
      s.loopToolCount = 0;
      s.lastStreamType = "";
      s.currentAssistantEl = null;
      s._pendingUserEl = null;
      s.queryStartTime = 0;
      if (label) retirePendingTools(s, label);
    }

    /**
     * A submit the daemon never started (#725, #741).
     *
     * `turnStillRunning` is carried by the refusal itself: `-32001` is proof a
     * turn holds the session's submitter lock, whatever this tab believed — and
     * the usual reason it believed otherwise is a gateway restart that emptied
     * the turn record this tab was reconciled against. Adopting the busy state
     * is the only honest answer (an idle-looking composer whose every attempt is
     * refused is exactly the "stuck page" the operator reported), and the typed
     * prompt goes back into the composer: a refusal that swallows what the
     * operator wrote is a lost prompt, not a message they can resend.
     *
     * Attachments are the exception and are named as such: they were handed to
     * the browser's file list and dropped, and nothing here can rebuild them.
     */
    function releaseUnstartedTurn(s, isActive, message, turnStillRunning) {
      const reason = message || "Submit refused";
      const refused = typeof s.submitText === "string" ? s.submitText : "";
      s.submitText = "";
      s.queryStartTime = turnStillRunning ? Date.now() : 0;
      s.currentText = "";
      s._streamCache = null;
      if (s._pendingUserEl) {
        markUserRowUnsent(s._pendingUserEl, reason);
        s._pendingUserEl = null;
      }
      const lost = s.attachmentsRefused
        ? " \u2014 attachments were not kept"
        : "";
      s.attachmentsRefused = false;
      const hint = turnStillRunning ? " \u2014 abort it to send this" : "";
      if (!isActive) {
        // The composer is ONE element for the whole page and it belongs to the
        // tab on screen: text committed from a background tab would sit under
        // the wrong session's title and be sent there. Park the prompt;
        // `activateTab` hands it back with the notice.
        s.refusedText = refused || s.refusedText || "";
        s.submitNotice = reason + lost + hint;
        return;
      }
      if (refused && typeof restoreComposerText === "function") {
        restoreComposerText(refused);
      }
      setBusy(!!turnStillRunning);
      addSystemMessage("\u26A0 Not sent \u2014 " + esc(reason) + hint + lost);
      setStatus(reason, "error");
    }

    /**
     * Hand back a prompt a background tab's refusal parked (#741). Called from
     * `activateTab`, the only place that may touch the shared composer on
     * another tab's behalf.
     */
    function restoreParkedRefusal(s) {
      if (!s || !s.refusedText) return;
      const parked = s.refusedText;
      if (typeof restoreComposerText === "function") {
        restoreComposerText(parked);
        s.refusedText = "";
      }
    }

    function clearTranscript() {
      const s = getActiveState();
      if (s.queryStartTime > 0) {
        addSystemMessage(
          "\u26A0 A turn is running \u2014 abort it before clearing",
        );
        setStatus("A turn is running \u2014 abort it before clearing", "error");
        return;
      }
      retirePendingTools(s, "Cleared");
      s.currentAssistantEl = null;
      s._currentTextEl = null;
      s._thinkingEl = null;
      s._streamCache = null;
      s._pendingUserEl = null;
      getActiveMsgEl().innerHTML = "";
    }

    return {
      capTranscriptFor,
      retirePendingTools,
      resetTurnState,
      releaseUnstartedTurn,
      restoreParkedRefusal,
      mergeComposer,
      switchDraft,
      inheritDraft,
      clearTranscript,
    };
  }

  window.KervanTurnState = { create, markUserRowUnsent };
})();

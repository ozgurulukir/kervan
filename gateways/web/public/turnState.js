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
   * @param {object} deps
   * @param {() => object} deps.getActiveState
   * @param {() => Element} deps.getActiveMsgEl
   * @param {(busy: boolean) => void} deps.setBusy
   * @param {(html: string) => void} deps.addSystemMessage
   * @param {(text: string, cls?: string) => void} deps.setStatus
   * @param {(s: object) => void} deps.clearStreamAffordances
   * @param {(s: string) => string} deps.esc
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

    function releaseUnstartedTurn(s, isActive, message) {
      const reason = message || "Submit refused";
      s.queryStartTime = 0;
      s.currentText = "";
      s._streamCache = null;
      if (s._pendingUserEl) {
        markUserRowUnsent(s._pendingUserEl, reason);
        s._pendingUserEl = null;
      }
      if (isActive) {
        setBusy(false);
        addSystemMessage("\u26A0 Not sent \u2014 " + esc(reason));
        setStatus(reason, "error");
      } else {
        s.submitNotice = reason;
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
      // A tail parked for a background tab describes the transcript just wiped.
      s.pendingTail = null;
      getActiveMsgEl().innerHTML = "";
    }

    return {
      capTranscriptFor,
      retirePendingTools,
      resetTurnState,
      releaseUnstartedTurn,
      clearTranscript,
    };
  }

  window.KervanTurnState = { create, markUserRowUnsent };
})();

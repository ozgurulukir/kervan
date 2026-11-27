/**
 * Tab history replay (#736, #662, #737).
 *
 * `talkTail` replies carry a tab's earlier conversation back into its transcript.
 * Three rules live here because nothing else can own them:
 *
 *   - a reply is routed by the tab that ASKED, not by which tab is on screen —
 *     every renderer writes through the active transcript, so a background tab's
 *     reply has nowhere to land and is parked until that tab comes forward (#736);
 *   - the purpose belongs to the REQUEST (`tailQueue`, FIFO): two asks can be in
 *     flight at once, and one flag could only describe the newest;
 *   - an `auto` reply never re-dumps into a populated transcript (#662), which is
 *     also the arm that makes a duplicate ask harmless.
 *
 * Self-contained so it can be tested without booting `app.js`.
 */
(function () {
  "use strict";

  function create(deps) {
    const {
      getActiveMsgEl,
      addUserMessage,
      addSystemMessage,
      ensureAssistantMessage,
      ensureTextSegment,
      renderAssistantText,
      esc,
      toolLabel,
    } = deps;

    // #662: the init-time auto-fetch only replays an empty transcript; with the
    // container already populated the tail is dropped instead of appended
    // mid-conversation. Explicit /history and the panel keep the inline block.
    function historyTailAction(purpose, containerEmpty) {
      return containerEmpty ? "replay" : purpose === "auto" ? "drop" : "inline";
    }

    /**
     * Forget one outstanding `talkTail` request whose reply will be read elsewhere (#736).
     * A purpose that outlives its reply makes an explicit `/history` look `auto` - dropped.
     */
    function forgetTailRequest(tab, msg) {
      if (msg.method === "talkTail") tab.state.tailQueue.shift();
    }

    /**
     * Ask for this tab's history tail — one helper for the `#662` init and the `#736`
     * activation. The purpose rides on the request (`tailQueue`): two can be in flight.
     */
    function askForTail(tab, purpose) {
      const s = tab.state;
      if (!(s.msgCount > 0) || tab.msgEl.querySelector(".msg")) return false;
      if (tab.ws?.readyState !== 1) return false;
      s.tailQueue.push(purpose);
      tab.ws.send(
        JSON.stringify({
          action: "rpc",
          method: "talkTail",
          params: { count: 100 },
        }),
      );
      return true;
    }

    /**
     * Replay, inline or drop a `talkTail` reply for `tab` (#736). Reads `tab.state`, but
     * the rows go through the ACTIVE transcript — both callers guarantee `tab` is it.
     */
    function handleTabTalkTail(msg, tab, purpose) {
      const s = tab.state;
      const ms = msg.data.messages || [];
      if (!ms.length) return "none";
      const action = historyTailAction(
        purpose,
        getActiveMsgEl().querySelectorAll(".msg").length === 0,
      );
      if (action === "drop") return "drop";
      if (action === "replay") {
        // The earlier messages are back in this window: the note cannot stay above them.
        getActiveMsgEl().querySelector(".transcript-trimmed")?.remove();
        let loopNum = 0;
        for (const m of ms) {
          const txt = (m.text || "").trim();
          const tools = m.tools || [];
          if (m.role === "user") {
            // Skip tool-result-only messages (they are part of the loop, not user input)
            if (!txt) continue;
            loopNum = 0;
            addUserMessage(txt);
          } else if (m.role === "assistant") {
            s.currentAssistantEl = null;
            s._currentTextEl = null;
            const hasTools = tools.length > 0;
            // If this assistant message has tools, it is a loop iteration
            if (hasTools) {
              loopNum++;
              // Add loop header
              const container = ensureAssistantMessage();
              const hdr = document.createElement("div");
              hdr.style.cssText =
                "font-size:11px;color:var(--text-dim);margin:4px 0;";
              hdr.textContent =
                "\u{1F504} loop " +
                loopNum +
                " (" +
                tools.length +
                " tool" +
                (tools.length > 1 ? "s" : "") +
                ")";
              container.appendChild(hdr);
              for (const t of tools) {
                const tn = toolLabel(t);
                const detail =
                  typeof t === "object" && t.detail ? t.detail : "";
                const d = document.createElement("details");
                d.className = "tool-call";
                const label =
                  tn === "Bash" && detail
                    ? "$ " + esc(detail)
                    : [
                          "FileRead",
                          "Read",
                          "FileWrite",
                          "Write",
                          "FileEdit",
                          "Edit",
                        ].includes(tn) && detail
                      ? esc(tn) + " " + esc(detail)
                      : esc(tn) + (detail ? " " + esc(detail) : "");
                d.innerHTML =
                  "<summary>\u26A1 " +
                  label +
                  '</summary><div class="tool-body" style="color:var(--text-dim)">' +
                  (detail ? esc(detail) : "(no detail)") +
                  "</div>";
                container.appendChild(d);
              }
            }
            if (txt) {
              s.currentText = txt;
              ensureTextSegment();
              renderAssistantText();
              s.currentText = "";
            }
            s.currentAssistantEl = null;
            s._currentTextEl = null;
          }
        }
        return "replay";
      }
      let h =
        '<div style="font-size:13px">\u{1F4DC} <b>History</b> (' +
        msg.data.count +
        "/" +
        msg.data.total +
        ')</div><div style="margin-top:8px;border-left:2px solid var(--border);padding-left:10px">';
      for (const m of ms) {
        const ts = esc(m.timestamp ? m.timestamp.slice(11, 19) : "");
        const txt = (m.text || "").trim();
        if (m.role === "user")
          h +=
            '<div style="margin:6px 0"><span style="color:var(--text-dim);font-size:11px">' +
            ts +
            '</span> <b style="color:var(--text-bright)">You</b><div style="margin-top:2px;color:var(--text)">' +
            (txt
              ? esc(txt.slice(0, 200)) + (txt.length > 200 ? "\u2026" : "")
              : "(attachment)") +
            "</div></div>";
        else if (m.role === "assistant")
          h +=
            '<div style="margin:6px 0"><span style="color:var(--text-dim);font-size:11px">' +
            ts +
            '</span> <b style="color:var(--accent)">BC</b>' +
            (m.tools && m.tools.length
              ? ' <span style="color:var(--cyan);font-size:11px">\u26A1' +
                m.tools.length +
                "</span>"
              : "") +
            '<div style="margin-top:2px;color:var(--text-dim)">' +
            (txt
              ? esc(txt.slice(0, 200)) + (txt.length > 200 ? "\u2026" : "")
              : m.tools && m.tools.length
                ? esc(m.tools.map(toolLabel).join(", "))
                : "...") +
            "</div></div>";
      }
      h += "</div>";
      addSystemMessage(h);
      return "inline";
    }

    return {
      historyTailAction,
      forgetTailRequest,
      askForTail,
      handleTabTalkTail,
    };
  }

  window.KervanTabHistory = { create };
})();

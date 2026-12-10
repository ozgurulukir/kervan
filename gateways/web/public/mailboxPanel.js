/**
 * Mailbox oversight panel — extracted from app.js (#770).
 *
 * See graphVisualizer.js for the classic-script module contract. The
 * `handleTabMessage` wrapper is published back through the injected setter.
 */
(function () {
  "use strict";

  function create(deps) {
    const {
      $,
      esc,
      getActiveWs,
      getActiveTab,
      getHandleTabMessage,
      setHandleTabMessage,
    } = deps;
    let handleTabMessage = getHandleTabMessage();

    const panel = $("mailbox-panel");
    if (!panel) return {};
    const listEl = $("mailbox-list"),
      readingEl = $("mailbox-reading"),
      healthEl = $("mailbox-health"),
      panesEl = $("mailbox-panes"),
      badge = $("mailbox-status-badge");
    let activeFolder = "inbox";
    let foldersData = null;
    let selectedId = null;
    let refreshTimer = null;

    function wsOpen() {
      const ws = getActiveWs();
      return !!ws && ws.readyState === 1;
    }
    function setBadge(kind, text) {
      badge.className = "mailbox-badge" + (kind ? " " + kind : "");
      badge.textContent = text;
    }
    function escAttr(v) {
      return esc(String(v === undefined || v === null ? "" : v)).replace(
        /"/g,
        "&quot;",
      );
    }
    function str(v, dflt) {
      return typeof v === "string" && v ? v : dflt || "—";
    }
    // Display-strip for peer aliases (#1011): Cc + Cf format controls +
    // Zl/Zp, mirroring ts-ipc/sanitize.ts sanitizeAlias — keep the
    // ranges in sync with that file (and its Rust source,
    // kervan-core/src/utils/format_control.rs). Falls back when
    // nothing survives stripping; storage/matching stay raw.
    function safeAliasText(v, dflt) {
      const cleaned = String(v === undefined || v === null ? "" : v)
        .replace(
          /[\u0000-\u001f\u007f-\u009f\u00ad\u0600-\u0605\u061c\u06dd\u070f\u0890-\u0891\u08e2\u180e\u200b-\u200f\u2028\u2029\u202a-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb\u{110bd}\u{110cd}\u{13430}-\u{1343f}\u{1bca0}-\u{1bca3}\u{1d173}-\u{1d17a}\u{e0001}\u{e0020}-\u{e007f}]/gu,
          "",
        )
        .trim();
      if (cleaned === "") return dflt || "unknown-node";
      return [...cleaned].slice(0, 64).join("");
    }
    function fmtSecs(v) {
      const n = Number(v);
      if (!isFinite(n) || n <= 0) return "—";
      try {
        return new Date(n * 1000).toLocaleString();
      } catch (e) {
        return "—";
      }
    }
    function attClass(att) {
      if (att === "verified" || att === "self") return "verified";
      if (att === "invalid" || att === "unknown_peer") return att;
      return "missing";
    }
    function attBadge(m) {
      const p =
        m && typeof m.provenance === "object" && m.provenance
          ? m.provenance
          : {};
      return (
        '<span class="mailbox-att ' +
        attClass(p.attestation) +
        '">' +
        esc(str(p.attestation, "missing")) +
        "</span>"
      );
    }
    function provStrip(m) {
      const p =
        m && typeof m.provenance === "object" && m.provenance
          ? m.provenance
          : {};
      return (
        '<div class="mailbox-provenance">' +
        "<span>peer: <b>" +
        esc(str(p.peer, "unknown_peer")) +
        "</b></span>" +
        "<span>alias: <b>" +
        esc(safeAliasText(str(p.alias, "—"), "—")) +
        "</b></span>" +
        "<span>tier: <b>" +
        esc(str(p.tier, "—")) +
        "</b></span>" +
        '<span>attestation: <b class="mailbox-att ' +
        attClass(p.attestation) +
        '">' +
        esc(str(p.attestation, "missing")) +
        "</b></span>" +
        "</div>"
      );
    }
    function payloadText(m) {
      const p = m ? m.payload : undefined;
      if (p === undefined || p === null) return "(empty payload)";
      // build_envelope wraps payload as a REAL JSON OBJECT {"text": payload};
      // unwrap the same canonical single-key shape here as the string branch
      // below, so object-form payloads render as text instead of raw JSON.
      // Multi-key objects and non-string text keep the raw render (cb57844).
      if (
        p &&
        typeof p === "object" &&
        !Array.isArray(p) &&
        Object.keys(p).length === 1 &&
        typeof p.text === "string"
      )
        return p.text;
      if (typeof p === "string") {
        try {
          const o = JSON.parse(p);
          // Unwrap ONLY the canonical single-key `{"text": ...}` fixture
          // payload; multi-key objects keep the raw JSON render so sibling
          // fields stay visible in the oversight pane.
          if (
            o &&
            typeof o === "object" &&
            !Array.isArray(o) &&
            typeof o.text === "string" &&
            Object.keys(o).length === 1
          )
            return o.text;
        } catch (e) {
          /* plain text payload */
        }
        return p;
      }
      try {
        return JSON.stringify(p, null, 2);
      } catch (e) {
        return String(p);
      }
    }
    function mbSend(method, params) {
      if (!wsOpen()) {
        setBadge("err", "Offline");
        renderMailboxError("Offline — daemon not connected.");
        return;
      }
      const msg = { action: "mailbox", method: method };
      if (params) msg.params = params;
      getActiveWs().send(JSON.stringify(msg));
      setBadge("", "Loading…");
    }
    function refresh() {
      if (activeFolder === "health") mbSend("mailbox.health");
      else mbSend("mailbox.list");
    }
    function startTimer() {
      if (refreshTimer) return;
      refreshTimer = setInterval(function () {
        if (!panel.classList.contains("hidden") && wsOpen()) refresh();
      }, 10000);
    }
    function stopTimer() {
      if (refreshTimer) {
        clearInterval(refreshTimer);
        refreshTimer = null;
      }
    }
    function showPanes() {
      healthEl.classList.add("hidden");
      panesEl.classList.remove("hidden");
    }
    function showHealth() {
      panesEl.classList.add("hidden");
      healthEl.classList.remove("hidden");
    }
    function renderList() {
      showPanes();
      const arr = foldersData ? foldersData[activeFolder] : null;
      if (!Array.isArray(arr)) {
        listEl.innerHTML =
          '<div class="mailbox-empty">No data for this folder yet.</div>';
        return;
      }
      if (arr.length === 0) {
        listEl.innerHTML =
          '<div class="mailbox-empty">No messages in this folder.</div>';
        return;
      }
      listEl.innerHTML = arr
        .map(function (m) {
          if (!m || typeof m !== "object") return "";
          const id = typeof m.messageId === "string" ? m.messageId : "";
          const sel = id && id === selectedId ? " selected" : "";
          const via =
            activeFolder === "queued" && m.queuedPeer
              ? '<span class="mailbox-row-type">via ' +
                esc(String(m.queuedPeer)) +
                "</span>"
              : "";
          return (
            '<div class="mailbox-row' +
            sel +
            '" data-mid="' +
            escAttr(id) +
            '">' +
            '<div class="mailbox-row-top"><span class="mailbox-row-from">' +
            esc(str(m.from, "?")) +
            " → " +
            esc(str(m.to, "?")) +
            "</span>" +
            attBadge(m) +
            "</div>" +
            '<div class="mailbox-row-sub"><span class="mailbox-row-time">' +
            esc(fmtSecs(m.createdAt)) +
            "</span>" +
            '<span class="mailbox-row-type">' +
            esc(str(m.type, "—")) +
            "</span>" +
            via +
            "</div></div>"
          );
        })
        .join("");
    }
    function renderReading(m) {
      if (!m || typeof m !== "object") {
        readingEl.innerHTML =
          '<div class="mailbox-empty">Message not found (missing or malformed detail).</div>';
        return;
      }
      readingEl.innerHTML =
        provStrip(m) +
        '<div class="mailbox-msg-meta">from: <b>' +
        esc(str(m.from)) +
        "</b><br>to: <b>" +
        esc(str(m.to)) +
        "</b><br>type: " +
        esc(str(m.type)) +
        " · created: " +
        esc(fmtSecs(m.createdAt)) +
        " · expires: " +
        esc(fmtSecs(m.expiresAt)) +
        (m.queuedPeer ? " · queued via " + esc(String(m.queuedPeer)) : "") +
        (m.refArtifactUrn
          ? "<br>artifact: " + esc(String(m.refArtifactUrn))
          : "") +
        (m.refArtifactHash
          ? " · hash: " + esc(String(m.refArtifactHash))
          : "") +
        "</div>" +
        (m.correlationId
          ? '<button id="btn-mailbox-thread" class="mailbox-btn">🧵 View thread</button>'
          : "") +
        '<div id="mailbox-thread-box"></div>' +
        '<div class="mailbox-msg-payload">' +
        esc(payloadText(m)) +
        "</div>";
      const tb = $("btn-mailbox-thread");
      if (tb)
        tb.addEventListener("click", function () {
          mbSend("mailbox.thread", { correlation_id: m.correlationId });
        });
    }
    function renderThread(d) {
      const box = $("mailbox-thread-box");
      if (!box) return;
      const msgs = d && Array.isArray(d.messages) ? d.messages : null;
      if (!msgs) {
        box.innerHTML =
          '<div class="mailbox-thread-head">Thread unavailable (malformed response).</div>';
        return;
      }
      if (msgs.length === 0) {
        box.innerHTML =
          '<div class="mailbox-thread-head">Thread: no messages.</div>';
        return;
      }
      box.innerHTML =
        '<div class="mailbox-thread-head">🧵 Thread (' +
        msgs.length +
        " message" +
        (msgs.length === 1 ? "" : "s") +
        ", grouped by correlation_id)</div>" +
        msgs
          .map(function (tm) {
            if (!tm || typeof tm !== "object") return "";
            // The selected message is already rendered in full by the reading
            // pane directly below this thread box (payload card included), so
            // rendering its payload here too duplicated it back-to-back —
            // most visibly for 1-message threads ("🧵 Thread (1 message…)").
            // Thread rows show summary only for the message open in the
            // detail pane; every other thread row keeps its full payload.
            const isOpenInDetail =
              typeof tm.messageId === "string" &&
              tm.messageId !== "" &&
              tm.messageId === selectedId;
            return (
              '<div class="mailbox-thread-item">' +
              provStrip(tm) +
              '<div class="mailbox-msg-meta">' +
              esc(str(tm.from)) +
              " → " +
              esc(str(tm.to)) +
              " · " +
              esc(fmtSecs(tm.createdAt)) +
              " · " +
              esc(str(tm.type)) +
              "</div>" +
              (isOpenInDetail
                ? ""
                : '<div class="mailbox-msg-payload">' +
                  esc(payloadText(tm)) +
                  "</div>") +
              "</div>"
            );
          })
          .join("");
    }
    function renderHealth(d) {
      showHealth();
      if (!d || typeof d !== "object") {
        healthEl.innerHTML =
          '<div class="mailbox-empty">Health unavailable (malformed response).</div>';
        return;
      }
      const peers = Array.isArray(d.peers) ? d.peers : [];
      const js =
        d.journalStats && typeof d.journalStats === "object"
          ? d.journalStats
          : null;
      let html = "<h4>Peer depth &amp; capacity</h4>";
      if (peers.length === 0)
        html +=
          '<div class="mailbox-empty">No mesh peers with mailbox state.</div>';
      html += peers
        .map(function (p) {
          if (!p || typeof p !== "object") return "";
          const cap = Number(p.inboxCapacity) || 0;
          const depth = Number(p.inboxDepth) || 0;
          const out = Number(p.outboundDepth) || 0;
          const drops = Number(p.drops) || 0;
          const pct =
            cap > 0 ? Math.min(100, Math.round((depth / cap) * 100)) : 0;
          return (
            '<div class="mailbox-peer"><div class="mailbox-peer-name">' +
            esc(
              safeAliasText(
                str(p.alias, str(p.peer, "unknown_peer")),
                str(p.peer, "unknown_peer"),
              ),
            ) +
            (p.tier
              ? ' <span class="mailbox-row-type">(' +
                esc(String(p.tier)) +
                ")</span>"
              : "") +
            "</div>" +
            '<div class="mailbox-bar"><div style="width:' +
            pct +
            '%"></div></div>' +
            '<div class="mailbox-bar-label">inbox ' +
            depth +
            "/" +
            cap +
            " · outbound " +
            out +
            " pending · drops: " +
            drops +
            "</div></div>"
          );
        })
        .join("");
      html += "<h4>Journal counters</h4>";
      if (!js) {
        html +=
          '<div class="mailbox-empty">journal_stats missing from response.</div>';
      } else {
        const keys = [
          "outboundDropped",
          "inboxDropped",
          "deliveredTotal",
          "duplicatesSuppressed",
          "expiredDropped",
          "staleDropped",
          "rejectedTotal",
          "ackedTotal",
          "wakesFired",
          "outboundPending",
          "peersWithPending",
          "inboxDepth",
        ];
        html +=
          '<div class="mailbox-stats-grid">' +
          keys
            .map(function (k) {
              const v = Number(js[k]);
              const val = isFinite(v) ? v : 0;
              const label = k.replace(/([A-Z])/g, " $1").toLowerCase();
              const cls =
                /dropped|expired|stale|rejected/.test(label) && val > 0
                  ? " bad"
                  : /delivered|acked/.test(label) && val > 0
                    ? " good"
                    : "";
              return (
                '<div class="mailbox-stat">' +
                esc(label) +
                '<b class="' +
                cls.trim() +
                '">' +
                val +
                "</b></div>"
              );
            })
            .join("") +
          "</div>";
      }
      healthEl.innerHTML = html;
    }
    function renderMailboxError(err) {
      if (activeFolder === "health") {
        showHealth();
        healthEl.innerHTML =
          '<div class="mailbox-empty">⚠ ' + esc(err) + "</div>";
      } else {
        showPanes();
        listEl.innerHTML =
          '<div class="mailbox-empty">⚠ ' + esc(err) + "</div>";
      }
    }
    function onMailboxResult(msg) {
      if (panel.classList.contains("hidden")) return;
      if (msg.error) {
        setBadge("err", "Error");
        renderMailboxError(String(msg.error));
        return;
      }
      setBadge("ok", "Live");
      const data = msg.data;
      if (msg.method === "mailbox.list") {
        foldersData =
          data &&
          typeof data === "object" &&
          data.folders &&
          typeof data.folders === "object"
            ? data.folders
            : null;
        // Issue #186: if the selected message vanished from every folder
        // (in-memory journal cleared on daemon restart), retire the selection
        // instead of leaving a dead payload/thread pane behind. Only retire on
        // positive evidence — a malformed response (foldersData null) keeps
        // the current selection.
        if (selectedId && foldersData) {
          const stillThere = Object.keys(foldersData).some(function (k) {
            return (
              Array.isArray(foldersData[k]) &&
              foldersData[k].some(function (x) {
                return x && x.messageId === selectedId;
              })
            );
          });
          if (!stillThere) {
            selectedId = null;
            const threadBox = $("mailbox-thread-box");
            if (threadBox) threadBox.innerHTML = "";
            readingEl.innerHTML =
              '<div class="mailbox-empty">Selection retired — the mailbox journal is in-memory and clears on daemon restart.</div>';
          }
        }
        // A stale list response must not flip the Health tab back to the panes.
        if (activeFolder !== "health") renderList();
      } else if (msg.method === "mailbox.detail") {
        renderReading(data && typeof data === "object" ? data.message : null);
      } else if (msg.method === "mailbox.thread") {
        renderThread(data);
      } else if (msg.method === "mailbox.health") {
        renderHealth(data);
      }
    }
    // Intercept mailboxResult before the generic handler (pattern: L2583/L3566).
    const _h = handleTabMessage;
    handleTabMessage = function (tab, msg) {
      // A mailbox reply from a background tab must not redraw the active panel.
      if (msg && msg.type === "mailboxResult" && tab.cwd === getActiveTab())
        onMailboxResult(msg);
      return _h(tab, msg);
    };
    listEl.addEventListener("click", function (ev) {
      const row = ev.target.closest(".mailbox-row");
      if (!row) return;
      selectedId = row.getAttribute("data-mid");
      const arr = foldersData ? foldersData[activeFolder] : null;
      const m = Array.isArray(arr)
        ? arr.find(function (x) {
            return x && x.messageId === selectedId;
          })
        : null;
      renderList();
      renderReading(m);
      if (m && m.correlationId)
        mbSend("mailbox.thread", { correlation_id: m.correlationId });
    });
    panel.querySelectorAll(".mailbox-tab").forEach(function (btn) {
      btn.addEventListener("click", function () {
        panel.querySelectorAll(".mailbox-tab").forEach(function (b) {
          b.classList.remove("active");
        });
        btn.classList.add("active");
        activeFolder = btn.getAttribute("data-folder") || "inbox";
        if (activeFolder === "health") showHealth();
        else showPanes();
        refresh();
      });
    });
    $("btn-mailbox").addEventListener("click", function () {
      panel.classList.remove("hidden");
      refresh();
      startTimer();
    });
    $("btn-mailbox-close").addEventListener("click", function () {
      panel.classList.add("hidden");
      stopTimer();
    });
    $("btn-mailbox-refresh").addEventListener("click", function () {
      refresh();
    });
    // 24A layer 4: the SmartUI activity-feed component dispatches this when
    // new mailbox.delivered correlation ids appear in the fleet event feed —
    // drive the panel's existing refresh path. The panel's own poll timer
    // fallback above is untouched (event fires only while panel is open).
    document.addEventListener("kervan:mailbox-delivered", function (ev) {
      if (
        !panel.classList.contains("hidden") &&
        ev &&
        ev.detail &&
        ev.detail.ids &&
        ev.detail.ids.length
      ) {
        refresh();
      }
    });

    setHandleTabMessage(handleTabMessage);
    return {};
  }

  window.KervanMailboxPanel = { create };
})();

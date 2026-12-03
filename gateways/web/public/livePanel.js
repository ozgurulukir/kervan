/**
 * Read-only Live Sessions & Daemon Health modal panel (#804).
 *
 * Strictly observational: allowlists only `sessionsList`, renders sanitized
 * HTML with zero mutation/termination actions, and exposes `render` so a
 * hermetic Node/vm test can verify multi-session rendering directly.
 */
(function () {
  "use strict";

  function formatBytes(bytes) {
    if (typeof bytes !== "number" || !Number.isFinite(bytes)) return "-";
    return (bytes / (1024 * 1024)).toFixed(1) + " MiB";
  }

  function formatUsage(s) {
    if (s.tokens_in == null && s.tokens_out == null && s.cost_usd == null) {
      return "-";
    }
    const tok = (s.tokens_in || 0) + (s.tokens_out || 0);
    const cost =
      typeof s.cost_usd === "number" ? s.cost_usd.toFixed(4) : "0.0000";
    return tok + " tok · $" + cost;
  }

  function create(deps) {
    const {
      $,
      esc,
      openPanel,
      panelOverlay,
      panelBody,
      panelRpc,
      getActiveTab,
      getHandleTabMessage,
      setHandleTabMessage,
    } = deps;

    let refreshTimer = null;

    function clearRefreshTimer() {
      if (refreshTimer !== null) {
        clearTimeout(refreshTimer);
        refreshTimer = null;
      }
    }

    function render(data) {
      const proc = data.process || {};
      const procBits = [
        proc.rss_bytes != null ? "RSS " + formatBytes(proc.rss_bytes) : null,
        typeof proc.cpu_secs === "number"
          ? "CPU " + proc.cpu_secs.toFixed(1) + "s"
          : null,
        proc.open_fds != null ? "FDs " + proc.open_fds : null,
        proc.threads != null ? "Threads " + proc.threads : null,
      ].filter(Boolean);

      let html =
        '<div style="font-size:12px;opacity:.85;margin-bottom:10px">' +
        "<strong>" +
        esc(String(data.live_sessions || 0)) +
        "</strong> live · " +
        "<strong>" +
        esc(String(data.attached_clients || 0)) +
        "</strong> clients · " +
        "uptime " +
        esc(String(data.uptime_s || 0)) +
        "s" +
        (data.stalled_sessions > 0
          ? ' · <span style="color:#e5534b;font-weight:600">' +
            esc(String(data.stalled_sessions)) +
            " stalled</span>"
          : "") +
        (procBits.length > 0 ? "<br>" + esc(procBits.join(" · ")) : "") +
        "</div>";

      const sessions = Array.isArray(data.sessions) ? data.sessions : [];
      if (sessions.length === 0) {
        html += '<div class="empty-msg">No active sessions.</div>';
      } else {
        for (const s of sessions) {
          const stateLabel = s.turn_stalled
            ? "STALLED"
            : s.turn_busy
              ? "Busy"
              : "Idle";
          const badgeColor = s.turn_stalled
            ? "#e5534b"
            : s.turn_busy
              ? "#d29922"
              : "#3fb950";
          html +=
            '<div class="panel-item">' +
            '<div style="display:flex;justify-content:space-between;align-items:center">' +
            "<span><strong>" +
            esc(s.session_id) +
            "</strong> " +
            '<span style="opacity:.7">(' +
            esc(s.kind) +
            ")</span></span>" +
            '<span style="color:' +
            badgeColor +
            ';font-weight:600">' +
            esc(stateLabel) +
            "</span>" +
            "</div>" +
            '<div style="font-size:12px;opacity:.85;margin-top:4px">' +
            esc(s.cwd || "-") +
            (s.model ? " · " + esc(s.model) : "") +
            "<br>" +
            "Clients: " +
            esc(String(s.attached_clients || 0)) +
            " · Usage: " +
            esc(formatUsage(s)) +
            (s.turn_started_at
              ? " · Turn started: " + esc(s.turn_started_at)
              : "") +
            (s.last_progress_at
              ? " · Progress: " + esc(s.last_progress_at)
              : "") +
            (s.turn_busy
              ? " · busy" +
                (s.current_tool ? " · " + esc(s.current_tool) : "") +
                (s.current_tool_elapsed_ms != null
                  ? " · " + Math.floor(s.current_tool_elapsed_ms / 1000) + "s"
                  : "") +
                (s.tool_overdue ? " · overdue" : "")
              : "") +
            "</div></div>";
        }
      }

      if (data.truncated) {
        html +=
          '<div style="font-size:12px;opacity:.7;margin-top:8px">' +
          esc(String(data.persisted_hidden || 0)) +
          " older persisted sessions hidden</div>";
      }

      panelBody.innerHTML = html;
      clearRefreshTimer();
      const titleNow = $("panel-title");
      const liveVisible =
        !panelOverlay.classList.contains("hidden") &&
        (!titleNow || String(titleNow.textContent || "").includes("Live"));
      if (liveVisible) {
        refreshTimer = setTimeout(() => {
          const titleCheck = $("panel-title");
          if (
            !panelOverlay.classList.contains("hidden") &&
            (!titleCheck ||
              String(titleCheck.textContent || "").includes("Live"))
          ) {
            panelRpc("sessionsList", {}, "live");
          }
        }, 3000);
      }
    }

    const btnLive = $("btn-live");
    if (btnLive) {
      btnLive.onclick = () => {
        clearRefreshTimer();
        openPanel(
          "🟢 Live Sessions",
          '<div class="empty-msg">Loading live sessions...</div>',
        );
        panelRpc("sessionsList", {}, "live");
      };
    }

    const prevHandler = getHandleTabMessage();
    setHandleTabMessage((tab, msg) => {
      const titleEl = $("panel-title");
      const titleOk =
        !titleEl || String(titleEl.textContent || "").includes("Live");
      if (
        msg &&
        msg.type === "rpcResult" &&
        msg.method === "sessionsList" &&
        !panelOverlay.classList.contains("hidden") &&
        titleOk &&
        (!getActiveTab || tab.cwd === getActiveTab())
      ) {
        render(msg.data || {});
        return;
      }
      if (prevHandler) prevHandler(tab, msg);
    });

    return { render };
  }

  window.KervanLivePanel = { create };
})();

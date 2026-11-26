/**
 * Management panel renderers: Memory, Cron, MCP, Background Tasks, History (#726).
 */
(function () {
  "use strict";

  function mcpStateColor(state) {
    if (state === "ready") return "var(--green)";
    if (state === "connecting") return "var(--accent)";
    if (state === "failed" || state === "disconnected") return "var(--red)";
    return "var(--text-dim)";
  }

  function create(deps) {
    const { $, panelOverlay, panelBody, openPanel, panelRpc, panelError, esc } =
      deps;
    let mcpRelistTimer = null;
    let mcpPanelServers = [];

    function renderMemoryPanel(memories) {
      const items = (memories || [])
        .map(
          (m) =>
            '<div class="panel-item"><div class="panel-item-text"><div>' +
            esc(m.content || m.text || "") +
            '</div><div class="panel-item-id">' +
            esc(m.id || "") +
            (m.category ? " \u00B7 " + esc(m.category) : "") +
            "</div></div></div>",
        )
        .join("");
      panelBody.innerHTML =
        items || '<div class="panel-empty">No memories</div>';
    }

    function renderCronPanel(jobs) {
      const items = (jobs || [])
        .map(
          (j) =>
            '<div class="panel-item"><div class="panel-item-text"><div>' +
            esc(j.name || j.id || "") +
            '</div><div class="panel-item-id">' +
            esc(j.schedule || "") +
            " \u00B7 " +
            (j.enabled
              ? '<span style="color:var(--green)">enabled</span>'
              : '<span style="color:var(--red)">disabled</span>') +
            '</div><div class="panel-item-id" style="margin-top:2px">' +
            esc((j.prompt || "").slice(0, 60)) +
            "</div></div></div>",
        )
        .join("");
      panelBody.innerHTML =
        items || '<div class="panel-empty">No cron jobs</div>';
    }

    function renderMcpPanel(data) {
      const el = $("panel-mcp-info");
      if (!el) return;
      const st = $("panel-mcp-status");
      if (st) st.textContent = "";
      if (data.error) {
        el.innerHTML = panelError(data.error);
        return;
      }
      mcpPanelServers = data.servers || [];
      const rows = mcpPanelServers
        .map((s, i) => {
          const rt = s.runtime || {};
          const state = rt.state || null;
          const color = state
            ? mcpStateColor(state)
            : s.disabled
              ? "var(--text-dim)"
              : "var(--green)";
          const cmd = s.command
            ? (s.command + " " + (s.args || []).join(" ")).trim()
            : "";
          const target = cmd || s.url || "";
          const meta = [];
          if (state) meta.push(state);
          if (rt.tool_count) meta.push(rt.tool_count + " tools");
          if (rt.restarts) meta.push(rt.restarts + " restarts");
          if (rt.reason) meta.push(rt.reason);
          let h =
            '<div class="panel-item"><div class="panel-item-text"><div>' +
            '<span style="color:' +
            color +
            '">\u25CF</span> <b>' +
            esc(s.name) +
            "</b>" +
            ' <span style="color:var(--text-dim)">[' +
            esc(s.server_type) +
            "] [" +
            esc(s.source) +
            "]</span></div>";
          if (target)
            h +=
              '<div class="panel-item-id">' +
              esc(
                target.length > 60 ? target.slice(0, 60) + "\u2026" : target,
              ) +
              "</div>";
          if (meta.length)
            h +=
              '<div class="panel-item-id">' +
              esc(meta.join(" \u2014 ")) +
              "</div>";
          h +=
            '</div><div class="panel-item-actions"><button class="btn-secondary" data-action="mcp-refresh" data-id="' +
            i +
            '">Refresh</button></div></div>';
          return h;
        })
        .join("");
      el.innerHTML =
        rows || '<div class="panel-empty">No MCP servers configured</div>';
    }

    function requestMcpRefresh(name) {
      panelRpc("mcpRefresh", { server: name });
      const st = $("panel-mcp-status");
      if (st)
        st.textContent = name
          ? "Refreshing " + name + "\u2026"
          : "Refreshing all servers\u2026";
      clearTimeout(mcpRelistTimer);
      mcpRelistTimer = setTimeout(() => {
        mcpRelistTimer = null;
        if (panelOverlay.classList.contains("hidden")) return;
        if (!$("panel-mcp-info")) return;
        panelRpc("listMcpServers");
      }, 2000);
    }

    function renderTasksPanel(tasks) {
      const items = (tasks || [])
        .map(
          (t) =>
            '<div class="panel-item"><div class="panel-item-text"><div>' +
            esc(t.description || t.id || "") +
            '</div><div class="panel-item-id">' +
            esc(t.id || "") +
            ' \u00B7 <span style="color:' +
            (t.status === "running"
              ? "var(--green)"
              : t.status === "failed"
                ? "var(--red)"
                : "var(--text-dim)") +
            '">' +
            esc(t.status || "unknown") +
            "</span></div></div>" +
            '<div class="panel-item-actions">' +
            (t.status === "running"
              ? '<button class="btn-danger" data-action="task-stop" data-id="' +
                esc(t.id) +
                '">Stop</button>'
              : "") +
            "</div></div>",
        )
        .join("");
      panelBody.innerHTML =
        items || '<div class="panel-empty">No background tasks</div>';
    }

    $("btn-cron").onclick = () => {
      openPanel(
        "\u23F0 Cron Jobs",
        '<div class="panel-empty">Loading...</div>',
      );
      panelRpc("cronList");
    };

    $("btn-mcp").onclick = () => {
      clearTimeout(mcpRelistTimer);
      mcpRelistTimer = null;
      openPanel(
        "\u{1F50C} MCP Servers",
        '<div id="panel-mcp-info" class="panel-empty">Loading...</div>' +
          '<div style="margin-top:12px;border-top:1px solid var(--border);padding-top:12px">' +
          '<button id="panel-mcp-refresh-all">Refresh All</button>' +
          '<span id="panel-mcp-status" style="margin-left:8px;color:var(--text-dim)"></span></div>',
      );
      $("panel-mcp-refresh-all").onclick = () => requestMcpRefresh(null);
      panelRpc("listMcpServers");
    };

    $("btn-tasks").onclick = () => {
      openPanel(
        "\u{1F4CB} Background Tasks",
        '<div class="panel-empty">Loading...</div>',
      );
      panelRpc("taskList");
    };

    $("btn-history").onclick = () => {
      openPanel(
        "\u{1F4DC} Conversation History",
        '<div class="panel-empty">Loading...</div>' +
          '<div style="margin-top:12px"><label>Count:</label> <input id="panel-hist-count" type="number" value="50" style="width:60px;display:inline-block"> <button id="panel-hist-load">Load</button></div>',
      );
      panelRpc("talkTail", { count: 50 });
      const loadBtn = $("panel-hist-load");
      if (loadBtn)
        loadBtn.onclick = () => {
          const c = parseInt($("panel-hist-count").value) || 50;
          panelRpc("talkTail", { count: c });
          panelBody.innerHTML = '<div class="panel-empty">Loading...</div>';
        };
    };

    window.panelMcpRefresh = function (i) {
      const s = mcpPanelServers[i];
      if (s) requestMcpRefresh(s.name);
    };

    window.panelTaskStop = function (id) {
      panelRpc("taskStop", { task_id: id });
      panelBody.innerHTML = '<div class="panel-empty">Stopping...</div>';
    };

    return {
      renderMemoryPanel,
      renderCronPanel,
      renderMcpPanel,
      requestMcpRefresh,
      renderTasksPanel,
    };
  }

  window.KervanPanels = { create, mcpStateColor };
})();

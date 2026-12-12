/**
 * Graph & DAG Visualizer — extracted from app.js (#770).
 *
 * A classic-script sibling bundle registered on `window`, loaded before app.js.
 * All app-owned state is injected through `create(deps)`: the mutable
 * `handleTabMessage` wrapper chain is published back through a setter so the
 * four interceptors keep their original order.
 */
(function () {
  "use strict";

  function create(deps) {
    const {
      $,
      KV,
      esc,
      escapeRegExp,
      panelRpc,
      renderTabBar,
      sanitizeDiagramSvg,
      tabBarExtras,
      getActiveTab,
      getHandleTabMessage,
      setHandleTabMessage,
    } = deps;
    let handleTabMessage = getHandleTabMessage();

    const graphPanel = $("graph-panel");
    if (!graphPanel) return {};

    const btnGraph = $("btn-graph"),
      btnCloseGraph = $("btn-close-graph"),
      btnGraphSplit = $("btn-graph-split"),
      btnExportSvg = $("btn-graph-export-svg"),
      btnCopyMermaid = $("btn-graph-copy-mermaid"),
      btnModeCausal = $("btn-graph-mode-causal"),
      btnModeTeam = $("btn-graph-mode-team"),
      causalControls = $("graph-causal-controls"),
      teamControls = $("graph-team-controls"),
      urnInput = $("graph-urn-input"),
      btnFetch = $("btn-graph-fetch"),
      btnTeamFetch = $("btn-graph-team-fetch"),
      teamStatusBadge = $("graph-team-status-badge"),
      timeTravelBar = $("graph-time-travel-bar"),
      btnScrubPrev = $("btn-scrub-prev"),
      btnScrubNext = $("btn-scrub-next"),
      btnScrubLive = $("btn-scrub-live"),
      scrubSlider = $("graph-scrub-slider"),
      seqBadge = $("graph-seq-badge"),
      timestampBadge = $("graph-timestamp-badge"),
      canvasViewport = $("graph-canvas-viewport"),
      canvasContainer = $("graph-canvas-container"),
      mermaidOutput = $("graph-mermaid-output"),
      emptyState = $("graph-empty-state"),
      btnZoomIn = $("btn-zoom-in"),
      btnZoomOut = $("btn-zoom-out"),
      btnZoomReset = $("btn-zoom-reset"),
      inspectorDrawer = $("graph-inspector-drawer"),
      inspectorTitle = $("inspector-node-title"),
      inspectorBody = $("inspector-body"),
      btnCloseInspector = $("btn-close-inspector");

    const graphState = {
      mode: "causal", // "causal" | "team"
      urn: "",
      whyData: null,
      normalizedGraph: null,
      mermaidCode: "",
      historyEvents: [],
      minSeq: 1,
      maxSeq: 1,
      currentSeq: null, // null means live head
      teamDef: null,
      activeTeamStatuses: {},
      transform: { scale: 1, x: 0, y: 0 },
      isDragging: false,
      dragStart: { x: 0, y: 0 },
      isFullWidth: false,
      debounceTimer: null,
    };

    // ── Mermaid Syntax Helpers ──
    function escapeMermaidId(id) {
      if (!id) return "node";
      if (/[^\x00-\x7F]/.test(id)) {
        let hash = 0;
        for (let i = 0; i < id.length; i++) {
          hash = ((hash << 5) - hash + id.charCodeAt(i)) | 0;
        }
        return "n_" + Math.abs(hash).toString(36);
      }
      let s = String(id).replace(/[^a-zA-Z0-9_]/g, "_");
      if (s.replace(/_/g, "").length === 0) {
        let hash = 0;
        for (let i = 0; i < id.length; i++) {
          hash = ((hash << 5) - hash + id.charCodeAt(i)) | 0;
        }
        s = "n_" + Math.abs(hash).toString(36);
      } else if (/^[0-9]/.test(s)) {
        s = "n_" + s;
      }
      return s;
    }

    function escapeMermaidLabel(text) {
      if (!text) return "";
      return (
        String(text)
          .replace(/"/g, "#quot;")
          .replace(/</g, "&lt;")
          .replace(/>/g, "&gt;")
          // A raw `|` closes an edge's `-->|label|` early and breaks the parse (#768).
          .replace(/\|/g, "#124;")
          .replace(/\r?\n/g, "<br/>")
          .trim()
      );
    }

    function shortLabel(urnOrId) {
      if (!urnOrId) return "";
      if (urnOrId.startsWith("urn:")) {
        const parts = urnOrId.split(":");
        return parts[parts.length - 1] || urnOrId;
      }
      return urnOrId;
    }

    function normalizeWhyToGraph(why) {
      if (!why || typeof why !== "object") {
        return { nodes: [], edges: [] };
      }
      if (Array.isArray(why?.nodes) && Array.isArray(why?.edges)) {
        return { nodes: [...why.nodes], edges: [...why.edges] };
      }
      if (!why?.target_urn) {
        return { nodes: [], edges: [] };
      }
      const nodesMap = new Map();
      const edges = [];
      const targetUrn = why.target_urn;
      nodesMap.set(targetUrn, {
        id: targetUrn,
        label: shortLabel(targetUrn),
        kind: "Entity",
        is_stale: Boolean(why?.is_stale),
        is_root_cause: Boolean(
          why?.is_stale &&
          (!why?.chain || why.chain.length === 0) &&
          why?.root_cause,
        ),
        metadata: {
          urn: targetUrn,
          is_stale: why?.is_stale,
          notes: why?.notes,
        },
      });

      const chain = why?.chain || [];
      let currentTarget = targetUrn;
      for (let i = 0; i < chain.length; i++) {
        const step = chain[i];
        const nodeId = step.node;
        const kind = nodeId.startsWith("urn:")
          ? "Entity"
          : nodeId.startsWith("act") || nodeId.startsWith("run")
            ? "Activity"
            : nodeId.startsWith("agent")
              ? "Agent"
              : "Activity";

        if (!nodesMap.has(nodeId)) {
          nodesMap.set(nodeId, {
            id: nodeId,
            label: shortLabel(nodeId),
            kind,
            is_stale: true,
            metadata: {
              seq: step.seq,
              relation: step.relation,
              description: step.description,
              causation_id: step.causation_id,
            },
          });
        }

        const rel = step.relation || "WasInvalidatedBy";
        let edgeKind = "WasInvalidatedBy";
        let edgeLabel = "invalidated by";
        if (/derived/i.test(rel)) {
          edgeKind = "WasDerivedFrom";
          edgeLabel = "derived from";
        } else if (/generated/i.test(rel)) {
          edgeKind = "WasGeneratedBy";
          edgeLabel = "generated by";
        } else if (/invalidated/i.test(rel)) {
          edgeKind = "WasInvalidatedBy";
          edgeLabel = step.seq
            ? "invalidated by (seq " + step.seq + ")"
            : "invalidated by";
        } else if (step.description) {
          edgeLabel = step.description;
        }

        edges.push({
          from: currentTarget,
          to: nodeId,
          kind: edgeKind,
          label: edgeLabel,
        });
        currentTarget = nodeId;
      }

      if (why?.root_cause && !nodesMap.has(why.root_cause)) {
        const rootId = why.root_cause;
        const kind = rootId.startsWith("urn:") ? "Entity" : "Activity";
        nodesMap.set(rootId, {
          id: rootId,
          label: shortLabel(rootId),
          kind,
          is_stale: true,
          is_root_cause: true,
          metadata: {
            root_cause: true,
            seq: why.root_seq,
            causation_id: why.root_causation_id,
          },
        });
        edges.push({
          from: currentTarget,
          to: rootId,
          kind: "WasInvalidatedBy",
          label: why.root_seq
            ? "root cause (seq " + why.root_seq + ")"
            : "root cause",
        });
      }

      return { nodes: Array.from(nodesMap.values()), edges };
    }

    function generateCausalMermaid(input) {
      const graph = normalizeWhyToGraph(input);
      if (graph.nodes.length === 0) {
        return 'graph TD\n  emptyNode["No graph data"]:::freshNode\n  classDef freshNode fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;';
      }
      const lines = ["graph TD", "  %% Node definitions"];

      for (const node of graph.nodes) {
        const id = escapeMermaidId(node.id);
        const label = escapeMermaidLabel(node.label || node.id);
        if (node.kind === "Entity") {
          const cls =
            node.is_stale || node.is_root_cause ? "staleNode" : "freshNode";
          lines.push("  " + id + '["📄 ' + label + '"]:::' + cls);
        } else if (node.kind === "Activity") {
          lines.push("  " + id + '{{"⚡ ' + label + '"}}:::activityNode');
        } else if (node.kind === "Agent") {
          lines.push("  " + id + '(["🤖 ' + label + '"]):::agentNode');
        } else {
          lines.push("  " + id + '["' + label + '"]:::freshNode');
        }
      }

      lines.push("  %% Edges");
      for (const edge of graph.edges) {
        const fromId = escapeMermaidId(edge.from);
        const toId = escapeMermaidId(edge.to);
        const rawKind = edge.kind || "";
        const rawLabel = edge.label ? escapeMermaidLabel(edge.label) : "";
        if (rawKind === "WasInvalidatedBy" || /invalidated/i.test(rawKind)) {
          const lbl = rawLabel || "invalidated by";
          lines.push("  " + fromId + " -.->|" + lbl + "| " + toId);
        } else if (rawKind === "WasDerivedFrom" || /derived/i.test(rawKind)) {
          const lbl = rawLabel || "derived from";
          lines.push("  " + fromId + " -->|" + lbl + "| " + toId);
        } else if (rawKind === "WasGeneratedBy" || /generated/i.test(rawKind)) {
          const lbl = rawLabel || "generated by";
          lines.push("  " + fromId + " ==>|" + lbl + "| " + toId);
        } else if (rawLabel) {
          lines.push("  " + fromId + " -->|" + rawLabel + "| " + toId);
        } else {
          lines.push("  " + fromId + " --> " + toId);
        }
      }

      lines.push(
        "  classDef freshNode fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;",
      );
      lines.push(
        "  classDef staleNode fill:#fce8e6,stroke:#c5221f,stroke-width:2px,color:#a50e0e;",
      );
      lines.push(
        "  classDef activityNode fill:#e8f0fe,stroke:#1a73e8,stroke-width:2px,color:#174ea6;",
      );
      lines.push(
        "  classDef agentNode fill:#fef7e0,stroke:#f9ab00,stroke-width:2px,color:#b06000;",
      );

      return lines.join("\n");
    }

    function generateTeamMermaid(teamDef, activeStatuses) {
      if (
        !teamDef ||
        !Array.isArray(teamDef.agents) ||
        teamDef.agents.length === 0
      ) {
        return 'graph LR\n  emptyTeam["No active team"]:::status_pending\n  classDef status_pending fill:#f1f3f4,stroke:#5f6368,stroke-width:1px,color:#3c4043;';
      }
      const lines = ["graph LR", "  %% Agent Nodes"];
      const agents = teamDef.agents;
      // Only the five declared classDefs are valid Mermaid class suffixes (#768).
      // An unknown daemon/agent status must degrade to a defined class, not emit
      // `:::status_running|x` and break the parse.
      const knownStatuses = [
        "pending",
        "running",
        "completed",
        "failed",
        "skipped",
      ];
      for (const agent of agents) {
        const rawStatus =
          (activeStatuses && activeStatuses[agent.id]) ||
          agent.status ||
          "pending";
        const status = knownStatuses.includes(rawStatus)
          ? rawStatus
          : "pending";
        const agentId = escapeMermaidId(agent.id);
        const agentName = escapeMermaidLabel(agent.name || agent.id);
        lines.push(
          "  " +
            agentId +
            '["' +
            agentName +
            "<br/><i>" +
            status +
            '</i>"]:::status_' +
            status,
        );
      }
      lines.push("  %% Dependencies");
      for (const agent of agents) {
        const agentId = escapeMermaidId(agent.id);
        for (const dep of agent.dependencies || []) {
          const depId = escapeMermaidId(dep);
          lines.push("  " + depId + " --> " + agentId);
        }
      }

      lines.push(
        "  classDef status_pending fill:#f1f3f4,stroke:#5f6368,stroke-width:1px,color:#3c4043;",
      );
      lines.push(
        "  classDef status_running fill:#e8f0fe,stroke:#1a73e8,stroke-width:2px,color:#174ea6;",
      );
      lines.push(
        "  classDef status_completed fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;",
      );
      lines.push(
        "  classDef status_failed fill:#fce8e6,stroke:#c5221f,stroke-width:2px,color:#a50e0e;",
      );
      lines.push(
        "  classDef status_skipped fill:#fef7e0,stroke:#f9ab00,stroke-width:1px,color:#b06000;",
      );

      return lines.join("\n");
    }

    // ── Pan / Zoom Engine ──
    function updateCanvasTransform() {
      if (!canvasContainer) return;
      canvasContainer.style.transform =
        "translate(" +
        graphState.transform.x +
        "px, " +
        graphState.transform.y +
        "px) scale(" +
        graphState.transform.scale +
        ")";
    }

    function resetCanvasTransform() {
      graphState.transform = { scale: 1, x: 0, y: 0 };
      updateCanvasTransform();
    }

    // ── Render Mermaid Diagram ──
    async function renderGraphMermaid(mermaidCode) {
      if (!mermaidCode || !mermaidOutput) return;
      graphState.mermaidCode = mermaidCode;
      // Second consumer of the bundle: the transcript path loads it too, but the
      // graph panel can be the first thing a fresh page renders.
      try {
        await KV.load("mermaid");
      } catch {
        return;
      }
      try {
        const renderId = "mermaid-graph-" + Math.random().toString(36).slice(2);
        const { svg } = await mermaid.render(renderId, mermaidCode);
        // Sanitized sink (#468): diagram source is model/agent-produced.
        mermaidOutput.innerHTML = sanitizeDiagramSvg(svg);
        if (emptyState) emptyState.style.display = "none";

        const svgEl = mermaidOutput.querySelector("svg");
        if (svgEl) {
          svgEl.style.width = "100%";
          svgEl.style.height = "auto";
          const nodeEls = svgEl.querySelectorAll(".node");
          for (const el of nodeEls) {
            el.style.cursor = "pointer";
            el.addEventListener("click", (e) => {
              e.stopPropagation();
              const rawId = el.id || "";
              findAndInspectNode(rawId, el.textContent || "");
            });
          }
        }
      } catch (err) {
        console.error("Mermaid render error:", err);
        mermaidOutput.innerHTML =
          '<div class="panel-error">Render error: ' +
          esc(err.message || "") +
          "</div>";
      }
    }

    // ── Inspector Drawer ──
    // Mermaid SVG node ids look like `<renderId>-<escapedId>-<index>`. Match the
    // escaped id as a whole token: `.includes("agent_1")` also matches
    // "agent_10" and opens the wrong node in the inspector (#768).
    function nodeIdMatches(rawNodeId, id) {
      const escaped = escapeMermaidId(id);
      if (!escaped) return false;
      return (
        rawNodeId === escaped ||
        rawNodeId.endsWith("-" + escaped) ||
        new RegExp("(^|[^A-Za-z0-9_])" + escapeRegExp(escaped) + "-\\d+$").test(
          rawNodeId,
        )
      );
    }
    function exactTextMatch(nodeText, ...values) {
      const text = String(nodeText || "").trim();
      return values.some((v) => v != null && text === String(v).trim());
    }
    function findAndInspectNode(rawNodeId, nodeText) {
      if (graphState.mode === "causal" && graphState.normalizedGraph) {
        for (const node of graphState.normalizedGraph.nodes) {
          if (
            nodeIdMatches(rawNodeId, node.id) ||
            exactTextMatch(nodeText, node.label, node.id)
          ) {
            showInspectorForCausalNode(node);
            return;
          }
        }
      }
      if (graphState.mode === "team" && graphState.teamDef) {
        for (const agent of graphState.teamDef.agents || []) {
          if (
            nodeIdMatches(rawNodeId, agent.id) ||
            exactTextMatch(nodeText, agent.name, agent.id)
          ) {
            showInspectorForAgentNode(agent);
            return;
          }
        }
      }
      showInspectorGeneric(rawNodeId, nodeText);
    }

    function showInspectorForCausalNode(node) {
      inspectorTitle.textContent = "Node: " + (node.label || node.id);
      const isStale = node.is_stale || node.is_root_cause;
      const badgeCls = isStale ? "stale" : "fresh";
      const badgeText = node.is_root_cause
        ? "Root Cause (Stale)"
        : isStale
          ? "Stale"
          : "Fresh";

      let html =
        '<div class="inspector-row"><div class="inspector-label">Type & Status</div><span class="inspector-badge ' +
        badgeCls +
        '">' +
        esc(badgeText) +
        '</span> · <span class="inspector-badge">' +
        esc(node.kind) +
        "</span></div>";

      html +=
        '<div class="inspector-row"><div class="inspector-label">Identifier</div><div class="inspector-val">' +
        esc(node.id) +
        "</div></div>";

      if (node.metadata) {
        if (node.metadata.seq !== undefined && node.metadata.seq !== null) {
          html +=
            '<div class="inspector-row"><div class="inspector-label">Sequence</div><div class="inspector-val">' +
            esc(String(node.metadata.seq)) +
            "</div></div>";
        }
        if (node.metadata.relation) {
          html +=
            '<div class="inspector-row"><div class="inspector-label">Relation</div><div class="inspector-val">' +
            esc(node.metadata.relation) +
            "</div></div>";
        }
        if (node.metadata.description) {
          html +=
            '<div class="inspector-row"><div class="inspector-label">Description</div><div class="inspector-val">' +
            esc(node.metadata.description) +
            "</div></div>";
        }
        if (node.metadata.causation_id) {
          html +=
            '<div class="inspector-row"><div class="inspector-label">Causation ID</div><div class="inspector-val">' +
            esc(node.metadata.causation_id) +
            "</div></div>";
        }
        if (
          Array.isArray(node.metadata.notes) &&
          node.metadata.notes.length > 0
        ) {
          html +=
            '<div class="inspector-row"><div class="inspector-label">Notes</div><div class="inspector-val">' +
            esc(node.metadata.notes.join("; ")) +
            "</div></div>";
        }
      }

      inspectorBody.innerHTML = html;
      inspectorDrawer.classList.remove("hidden");
    }

    function showInspectorForAgentNode(agent) {
      inspectorTitle.textContent = "Agent: " + (agent.name || agent.id);
      const status =
        graphState.activeTeamStatuses[agent.id] || agent.status || "pending";
      const badgeCls =
        status === "running"
          ? "running"
          : status === "completed"
            ? "completed"
            : status === "failed"
              ? "failed"
              : "";

      let html =
        '<div class="inspector-row"><div class="inspector-label">Status</div><span class="inspector-badge ' +
        badgeCls +
        '">' +
        esc(status) +
        "</span></div>";

      html +=
        '<div class="inspector-row"><div class="inspector-label">Agent ID</div><div class="inspector-val">' +
        esc(agent.id) +
        "</div></div>";

      if (agent.name) {
        html +=
          '<div class="inspector-row"><div class="inspector-label">Name</div><div class="inspector-val">' +
          esc(agent.name) +
          "</div></div>";
      }

      if (agent.prompt) {
        html +=
          '<div class="inspector-row"><div class="inspector-label">Task Prompt</div><div class="inspector-val">' +
          esc(agent.prompt) +
          "</div></div>";
      }

      if (agent.dependencies && agent.dependencies.length > 0) {
        html +=
          '<div class="inspector-row"><div class="inspector-label">Dependencies</div><div class="inspector-val">' +
          esc(agent.dependencies.join(", ")) +
          "</div></div>";
      }

      inspectorBody.innerHTML = html;
      inspectorDrawer.classList.remove("hidden");
    }

    function showInspectorGeneric(id, text) {
      inspectorTitle.textContent = "Node Details";
      inspectorBody.innerHTML =
        '<div class="inspector-row"><div class="inspector-label">Node Text</div><div class="inspector-val">' +
        esc(text) +
        '</div></div><div class="inspector-row"><div class="inspector-label">Element ID</div><div class="inspector-val">' +
        esc(id) +
        "</div></div>";
      inspectorDrawer.classList.remove("hidden");
    }

    // ── Scrubber Dispatch ──
    function dispatchScrubQuery(seq) {
      if (graphState.debounceTimer) clearTimeout(graphState.debounceTimer);
      graphState.currentSeq = seq;
      seqBadge.textContent = "Seq: " + seq + " / " + graphState.maxSeq;
      btnScrubLive.classList.remove("active");
      updateTimestampBadgeForSeq(seq);

      graphState.debounceTimer = setTimeout(() => {
        if (graphState.urn) {
          panelRpc(
            "catalogWhy",
            { urn_or_path: graphState.urn, at: String(seq) },
            "graph",
          );
        }
      }, 150);
    }

    function updateTimestampBadgeForSeq(seq) {
      if (!timestampBadge || !Array.isArray(graphState.historyEvents)) return;
      const ev = graphState.historyEvents.find((e) => e.seq === seq);
      if (ev?.recorded_at) {
        try {
          timestampBadge.textContent = new Date(
            ev.recorded_at,
          ).toLocaleTimeString();
        } catch {
          timestampBadge.textContent = ev.recorded_at;
        }
      } else {
        timestampBadge.textContent = "";
      }
    }

    // ── UI Listeners Wireup ──
    btnModeCausal.onclick = () => {
      graphState.mode = "causal";
      btnModeCausal.classList.add("active");
      btnModeTeam.classList.remove("active");
      causalControls.classList.remove("hidden");
      teamControls.classList.add("hidden");
      timeTravelBar.style.display = "flex";
      if (graphState.whyData) {
        const m = generateCausalMermaid(graphState.whyData);
        renderGraphMermaid(m);
      }
    };

    btnModeTeam.onclick = () => {
      graphState.mode = "team";
      btnModeTeam.classList.add("active");
      btnModeCausal.classList.remove("active");
      causalControls.classList.add("hidden");
      teamControls.classList.remove("hidden");
      timeTravelBar.style.display = "none";
      if (graphState.teamDef) {
        const m = generateTeamMermaid(
          graphState.teamDef,
          graphState.activeTeamStatuses,
        );
        renderGraphMermaid(m);
      } else {
        panelRpc("teamList", undefined, "graph");
      }
    };

    btnFetch.onclick = () => {
      const urn = urnInput.value.trim();
      if (!urn) return;
      graphState.urn = urn;
      graphState.currentSeq = null;
      btnScrubLive.classList.add("active");
      panelRpc("catalogWhy", { urn_or_path: urn }, "graph");
      panelRpc("catalogHistory", { urn_or_path: urn, limit: 100 }, "graph");
    };
    urnInput.onkeydown = (e) => {
      if (e.key === "Enter") btnFetch.click();
    };

    btnTeamFetch.onclick = () => {
      // The daemon exposes no per-id team fetch; teamList is the only source.
      panelRpc("teamList", undefined, "graph");
    };

    scrubSlider.oninput = () => {
      const seq = parseInt(scrubSlider.value, 10);
      dispatchScrubQuery(seq);
    };

    btnScrubPrev.onclick = () => {
      const cur =
        graphState.currentSeq !== null
          ? graphState.currentSeq
          : graphState.maxSeq;
      if (cur > graphState.minSeq) {
        const next = cur - 1;
        scrubSlider.value = String(next);
        dispatchScrubQuery(next);
      }
    };

    btnScrubNext.onclick = () => {
      const cur =
        graphState.currentSeq !== null
          ? graphState.currentSeq
          : graphState.maxSeq;
      if (cur < graphState.maxSeq) {
        const next = cur + 1;
        scrubSlider.value = String(next);
        dispatchScrubQuery(next);
      }
    };

    btnScrubLive.onclick = () => {
      graphState.currentSeq = null;
      btnScrubLive.classList.add("active");
      scrubSlider.value = String(graphState.maxSeq);
      seqBadge.textContent =
        "Seq: " + graphState.maxSeq + " / " + graphState.maxSeq;
      updateTimestampBadgeForSeq(graphState.maxSeq);
      if (graphState.urn) {
        panelRpc("catalogWhy", { urn_or_path: graphState.urn }, "graph");
      }
    };

    btnZoomIn.onclick = () => {
      graphState.transform.scale = Math.min(
        4.0,
        graphState.transform.scale * 1.2,
      );
      updateCanvasTransform();
    };

    btnZoomOut.onclick = () => {
      graphState.transform.scale = Math.max(
        0.2,
        graphState.transform.scale / 1.2,
      );
      updateCanvasTransform();
    };

    btnZoomReset.onclick = resetCanvasTransform;
    canvasViewport.ondblclick = resetCanvasTransform;

    canvasViewport.onwheel = (e) => {
      e.preventDefault();
      const factor = e.deltaY < 0 ? 1.15 : 0.85;
      graphState.transform.scale = Math.min(
        4.0,
        Math.max(0.2, graphState.transform.scale * factor),
      );
      updateCanvasTransform();
    };

    canvasViewport.onmousedown = (e) => {
      if (
        e.target.closest(".graph-zoom-controls") ||
        e.target.closest("#graph-inspector-drawer")
      )
        return;
      graphState.isDragging = true;
      graphState.dragStart = {
        x: e.clientX - graphState.transform.x,
        y: e.clientY - graphState.transform.y,
      };
      canvasViewport.classList.add("dragging");
    };

    window.addEventListener("mousemove", (e) => {
      if (graphState.isDragging) {
        graphState.transform.x = e.clientX - graphState.dragStart.x;
        graphState.transform.y = e.clientY - graphState.dragStart.y;
        updateCanvasTransform();
      }
    });

    window.addEventListener("mouseup", () => {
      if (graphState.isDragging) {
        graphState.isDragging = false;
        canvasViewport.classList.remove("dragging");
      }
    });

    btnCloseInspector.onclick = () => inspectorDrawer.classList.add("hidden");

    btnGraphSplit.onclick = () => {
      graphState.isFullWidth = !graphState.isFullWidth;
      graphPanel.classList.toggle("full-width", graphState.isFullWidth);
      const splitEl = $("content-split");
      if (splitEl)
        splitEl.classList.toggle("graph-full-width", graphState.isFullWidth);
      btnGraphSplit.textContent = graphState.isFullWidth ? "◧ Dock" : "◨ Split";
    };

    btnExportSvg.onclick = () => {
      const svgEl = mermaidOutput.querySelector("svg");
      if (!svgEl) return;
      const serializer = new XMLSerializer();
      const source = serializer.serializeToString(svgEl);
      const blob = new Blob([source], { type: "image/svg+xml;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      const baseName = graphState.urn
        ? graphState.urn.replace(/[^a-zA-Z0-9_-]/g, "_")
        : graphState.mode === "team"
          ? "team-task-dag"
          : "causal-graph";
      a.download = baseName + ".svg";
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(url);
    };

    btnCopyMermaid.onclick = () => {
      if (!graphState.mermaidCode) return;
      navigator.clipboard.writeText(graphState.mermaidCode).then(() => {
        const orig = btnCopyMermaid.textContent;
        btnCopyMermaid.textContent = "✓ Copied";
        setTimeout(() => {
          btnCopyMermaid.textContent = orig;
        }, 1500);
      });
    };

    btnGraph.onclick = () => {
      const isHidden = graphPanel.classList.toggle("hidden");
      const tabToggle = document.querySelector(".tab-graph-toggle");
      if (tabToggle) tabToggle.classList.toggle("active", !isHidden);
      // The node inspector is nested inside the panel (z-20 inside a z-10
      // surface): hiding the parent while the child is still open leaves an
      // invisible surface in `DISMISSABLE`, so Escape would spend itself on a
      // close control nobody can see.
      if (isHidden) inspectorDrawer.classList.add("hidden");
      if (!isHidden) {
        $("diff-panel")?.classList.add("hidden");
        if (!graphState.whyData && !graphState.teamDef) {
          if (urnInput.value.trim()) btnFetch.click();
        }
      }
    };

    btnCloseGraph.onclick = () => {
      graphPanel.classList.add("hidden");
      // Same reason as `btnGraph`: the nested inspector must not outlive its panel.
      inspectorDrawer.classList.add("hidden");
      const tabToggle = document.querySelector(".tab-graph-toggle");
      if (tabToggle) tabToggle.classList.remove("active");
      if (graphState.isFullWidth) {
        graphState.isFullWidth = false;
        graphPanel.classList.remove("full-width");
        const splitEl = $("content-split");
        if (splitEl) splitEl.classList.remove("graph-full-width");
        btnGraphSplit.textContent = "◨ Split";
      }
    };

    // Theme change listener for Mermaid diagram reactivity
    const themePicker = $("theme-picker");
    if (themePicker) {
      themePicker.addEventListener("change", () => {
        if (
          graphState.mermaidCode &&
          !graphPanel.classList.contains("hidden")
        ) {
          setTimeout(() => {
            renderGraphMermaid(graphState.mermaidCode);
          }, 50);
        }
      });
    }

    // Tab bar hook: a chip renderer, not a `renderTabBar` wrapper. The bar is
    // emptied before the extras run, so there is nothing to remove first — and a
    // re-init cannot stack a second wrapper (or a second chip).
    function renderGraphTabChip(bar) {
      if (!bar || !graphPanel) return;
      const graphTabBtn = document.createElement("div");
      graphTabBtn.className =
        "tab tab-graph-toggle" +
        (!graphPanel.classList.contains("hidden") ? " active" : "");
      graphTabBtn.innerHTML = "📊 Graph &amp; DAG";
      graphTabBtn.title = "Toggle Graph & DAG Visualizer";
      graphTabBtn.onclick = (e) => {
        e.stopPropagation();
        btnGraph?.click();
      };
      bar.appendChild(graphTabBtn);
    }
    // `initGraphVisualizer` is an IIFE, so this runs once; the guard is what keeps
    // a future second call from drawing the chip twice.
    if (!tabBarExtras.includes(renderGraphTabChip)) {
      tabBarExtras.push(renderGraphTabChip);
    }
    renderTabBar();

    // Hook into handleTabMessage for visualizer RPC results and streams
    const _h = handleTabMessage;
    handleTabMessage = function (tab, msg) {
      // `catalog/event` and `teamEvent` are fanned out to every open socket by
      // the server. Only the active tab may render or issue follow-up RPCs (#768);
      // a late reply from another tab still reaches its own handlers below.
      if (tab.cwd !== getActiveTab()) {
        _h(tab, msg);
        return;
      }
      if (msg.type === "rpcResult") {
        if (msg.method === "catalogWhy") {
          const why = msg.data;
          // Rejected RPCs never reach here: KervanRpcErrorGuard owns data.error.
          if (why) {
            graphState.whyData = why;
            graphState.normalizedGraph = normalizeWhyToGraph(why);
            const m = generateCausalMermaid(why);
            renderGraphMermaid(m);
            if (graphState.currentSeq !== null) {
              seqBadge.textContent =
                "Seq: " + graphState.currentSeq + " / " + graphState.maxSeq;
              btnScrubLive.classList.remove("active");
            } else {
              seqBadge.textContent =
                "Seq: " + graphState.maxSeq + " / " + graphState.maxSeq;
              btnScrubLive.classList.add("active");
              if (scrubSlider) scrubSlider.value = String(graphState.maxSeq);
            }
          }
        } else if (msg.method === "catalogHistory") {
          const hist = msg.data;
          if (hist && Array.isArray(hist.events)) {
            graphState.historyEvents = hist.events;
            if (hist.events.length > 0) {
              const seqs = hist.events
                .map((e) => e.seq)
                .filter((s) => typeof s === "number");
              graphState.minSeq = seqs.length > 0 ? Math.min(...seqs) : 1;
              graphState.maxSeq = seqs.length > 0 ? Math.max(...seqs) : 1;
              if (scrubSlider) {
                scrubSlider.min = String(graphState.minSeq);
                scrubSlider.max = String(graphState.maxSeq);
                scrubSlider.value = String(
                  graphState.currentSeq !== null
                    ? graphState.currentSeq
                    : graphState.maxSeq,
                );
                scrubSlider.disabled = false;
              }
              if (graphState.currentSeq === null) {
                seqBadge.textContent =
                  "Seq: " + graphState.maxSeq + " / " + graphState.maxSeq;
                updateTimestampBadgeForSeq(graphState.maxSeq);
              }
            }
          }
        } else if (msg.method === "teamList") {
          // Prefer a live run; the daemon orders the rest newest-first, so
          // the fallback is the latest team rather than a random map entry.
          const teams = Array.isArray(msg.data?.teams) ? msg.data.teams : [];
          const team =
            msg.data?.team ||
            teams.find((t) => t?.status === "running") ||
            teams[0];
          if (team && Array.isArray(team.agents) && team.agents.length > 0) {
            graphState.teamDef = team;
            teamStatusBadge.textContent = team.status || "Active";
            teamStatusBadge.className =
              "graph-badge" + (team.status === "running" ? " active" : "");
            const m = generateTeamMermaid(team, graphState.activeTeamStatuses);
            renderGraphMermaid(m);
          } else {
            teamStatusBadge.textContent = "No teams";
            teamStatusBadge.className = "graph-badge";
            if (mermaidOutput) mermaidOutput.innerHTML = "";
            if (emptyState) {
              emptyState.style.display = "block";
              emptyState.textContent = "No active multi-agent teams found.";
            }
          }
        }
      } else if (msg.type === "teamEvent") {
        const data = msg.data || {};
        const method = msg.method || "";
        if (method === "team/started") {
          graphState.activeTeamStatuses = {};
          teamStatusBadge.textContent = "Running";
          teamStatusBadge.className = "graph-badge active";
        } else if (method === "team/wave_started") {
          for (const id of data.agent_ids || []) {
            graphState.activeTeamStatuses[id] = "running";
          }
        } else if (method === "team/agent_progress") {
          if (data.agent_id) {
            graphState.activeTeamStatuses[data.agent_id] = "running";
          }
        } else if (method === "team/agent_completed") {
          if (data.agent_id) {
            graphState.activeTeamStatuses[data.agent_id] = data.success
              ? "completed"
              : "failed";
          }
        } else if (method === "team/completed") {
          teamStatusBadge.textContent = data.success ? "Completed" : "Failed";
          teamStatusBadge.className = "graph-badge";
        }
        if (graphState.mode === "team" && graphState.teamDef) {
          const m = generateTeamMermaid(
            graphState.teamDef,
            graphState.activeTeamStatuses,
          );
          renderGraphMermaid(m);
        }
      } else if (msg.type === "catalogEvent") {
        if (
          graphState.mode === "causal" &&
          graphState.urn &&
          graphState.currentSeq === null
        ) {
          panelRpc("catalogWhy", { urn_or_path: graphState.urn }, "graph");
          panelRpc(
            "catalogHistory",
            { urn_or_path: graphState.urn, limit: 100 },
            "graph",
          );
        }
      }

      _h(tab, msg);
    };

    setHandleTabMessage(handleTabMessage);
    return {};
  }

  window.KervanGraphVisualizer = { create };
})();

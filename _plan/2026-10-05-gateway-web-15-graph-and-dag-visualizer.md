# Plan 15: Web Gateway Interactive Causal Graph & DAG Visualizer

> **Scope**: Add an interactive, real-time visualizer for W3C PROV Causality Graphs and multi-agent
> task execution DAGs directly into `gateways/web` (HTML/CSS/JS frontend and WebSocket IPC bridge).
> **Target Date**: 2026-10-07
> **Status**: Completed
> **Depends on**: [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md), [Plan 09: DagScheduler petgraph Migration](2026-10-05-team-orchestration-09-dagscheduler-petgraph-migration.md), [Plan 10: Causality & Time-Travel Remote Surfaces](2026-10-05-freshness-evolution-10-causality-and-time-travel-surfaces.md)
> **Blocks**: none

---

## 1. Executive Summary

BaoClaw now possesses an event-sourced asset catalog with W3C PROV causality lineage (Plan 08/10) and a `petgraph`-backed multi-agent task DAG scheduler (Plan 09). While command-line users can query `/catalog why`, `bao-team dot`, and `bao-team catalog history`, visual inspection of complex dependency chains and execution waves remains constrained to static terminal text cards.

`gateways/web` already includes Mermaid 10 (`mermaid.min.js`), an authenticated WebSocket bridge, and a generic JSON-RPC passthrough channel (`action: "rpc"`).

This plan introduces a dedicated **Graph & DAG Visualizer** in `gateways/web`:

1. **Interactive Causality Graph**: Visualizes artifact ancestry, generation activities, sub-agent derivations, and staleness invalidation paths (`catalogWhy`) rendered as interactive Mermaid/SVG graphs.
2. **Interactive Time-Travel Replay Bar**: Allows users to slide across historical event sequences (`seq`), triggering `catalogHistory` / `catalogWhy` with `--at <seq>` and seeing graph state evolve dynamically.
3. **Live Team Task DAG Visualizer**: Subscribes to real-time `team.event` WebSocket streams to animate task DAGs wave-by-wave, showing status badges (`Pending`, `Running`, `Completed`, `Failed`, `Skipped`) with node inspection modals.

---

## 2. Goals and Non-goals

### Goals

1. **Integrated Web Dashboard Panel**: Add a first-class "📊 Graph & DAG" view in `gateways/web` accessible via sidebar navigation and split-view tabs.
2. **Dynamic Causal Graph Generation**: Automatically convert JSON-RPC `catalogWhy` and `catalogHistory` payloads into structured Mermaid diagrams (`graph TD` with typed nodes: Entity, Activity, Agent).
3. **Time-Travel Scrubbing**: Provide an interactive sequence scrubber (`seq` slider / input) to inspect historical causal graphs at any past point in time without re-running computations.
4. **Live Multi-Agent DAG Animation**: Stream `TeamEvent` messages over WebSocket to dynamically colorize and update node states in active multi-agent workflows.
5. **Interactive Node Inspector**: Enable clicking any graph node (artifact, task, agent) to open a slide-out drawer displaying metadata, content hashes, git provenance, and logs.
6. **Pan, Zoom & Export**: Support SVG drag-to-pan, scroll-to-zoom, and one-click SVG/PNG export for architecture documentation.

### Non-goals

- Replacing CLI commands (`bao-team dot`, `bao-team catalog why`); CLI tools remain canonical for headless environments.
- Adding heavy client-side graph rendering frameworks (e.g. D3.js, Cytoscape); lightweight Mermaid 10 and native SVG transforms provide zero-bloat rendering.
- Storing client visualization state in the daemon database.

---

## 3. Design Decisions & Trade-Offs

| Decision                                                  | Alternative Rejected                                | Why                                                                                                                           |
| --------------------------------------------------------- | --------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| Client-side Mermaid 10 rendering with SVG post-processing | Server-side Graphviz PNG/SVG rendering (`dot`)      | Zero external binary dependency in gateway container; renders instantly in browser with smooth CSS transitions.               |
| Reuse generic `action: "rpc"` in `server.ts`              | Custom `/api/graph` HTTP endpoints                  | Eliminates code duplication; leverages existing authenticated WebSocket and JSON-RPC router (`catalogWhy`, `catalogHistory`). |
| Native CSS Matrix Pan/Zoom container                      | External pan/zoom npm library (e.g. `svg-pan-zoom`) | Keeps `gateways/web` lightweight with zero new runtime npm dependencies; robust on touch and desktop.                         |
| Split-screen docked panel alongside chat                  | Standalone separate web app                         | Operators monitor real-time chat thought streams and causal dependencies concurrently during agent runs.                      |

---

## 4. File Structure & Target Modules

```text
gateways/web/
  public/
    index.html          # Add Graph & DAG sidebar button and visualizer container
    style.css           # Styling for graph canvas, time-travel scrubber, and inspector drawer
    app.js              # Graph visualizer controller, Mermaid generator, and WebSocket wireup
  src/
    server.ts           # Forward team event broadcasts and catalog streams to web clients
    visualizer.test.ts  # Mermaid syntax generator and data transformer unit tests
```

---

## 5. Architecture & Data Flow

```text
┌────────────────────────────────────────────────────────────────────────┐
│                          BaoClaw Web Client                            │
│                                                                        │
│   ┌─────────────────────┐               ┌──────────────────────────┐   │
│   │   Chat & Thoughts   │               │   Graph & DAG Canvas     │   │
│   │   (Live Stream)     │               │   (Interactive SVG)      │   │
│   └──────────┬──────────┘               └────────────▲─────────────┘   │
│              │                                       │                 │
│              │ User clicks node / scrubs seq         │ Render Mermaid  │
│              ▼                                       │                 │
│   ┌──────────────────────────────────────────────────┴─────────────┐   │
│   │             GraphVisualizerController (app.js)                 │   │
│   │     • Causal graph builder     • Team DAG animator             │   │
│   │     • Time-travel scrubber     • SVG Pan/Zoom engine           │   │
│   └──────────────────────────┬─────────────────────────────────────┘   │
└──────────────────────────────┼─────────────────────────────────────────┘
                               │ WebSocket (action: "rpc" / events)
                               ▼
┌────────────────────────────────────────────────────────────────────────┐
│                   BaoClaw Web Gateway (server.ts)                      │
│                Bridges WebSockets to Unix Domain Socket                │
└──────────────────────────────┬─────────────────────────────────────────┘
                               │ UDS JSON-RPC
                               ▼
┌────────────────────────────────────────────────────────────────────────┐
│                         BaoClaw Daemon                                 │
│    • catalogWhy / catalogHistory     • team.event broadcast stream     │
│    • DagScheduler execution waves    • CausalityGraph / Provenance     │
└────────────────────────────────────────────────────────────────────────┘
```

---

## 6. Detailed Technical Specifications

### 6.1 Mermaid Causal Graph Generator (`app.js`)

Converts `CatalogWhyResult` into a Mermaid flowchart:

```javascript
function generateCausalMermaid(whyResult) {
  let lines = ["graph TD"];
  lines.push("  %% Node definitions");
  for (const node of whyResult.nodes) {
    if (node.kind === "Entity") {
      const cls = node.is_stale ? "staleNode" : "freshNode";
      lines.push(
        `  ${escapeId(node.id)}["📄 ${escapeLabel(node.label)}"]:::${cls}`,
      );
    } else if (node.kind === "Activity") {
      lines.push(
        `  ${escapeId(node.id)}{{"⚡ ${escapeLabel(node.label)}"}}:::activityNode`,
      );
    } else if (node.kind === "Agent") {
      lines.push(
        `  ${escapeId(node.id)}(["🤖 ${escapeLabel(node.label)}"]):::agentNode`,
      );
    }
  }
  lines.push("  %% Edges");
  for (const edge of whyResult.edges) {
    if (edge.kind === "WasInvalidatedBy") {
      lines.push(
        `  ${escapeId(edge.from)} -.->|invalidated by| ${escapeId(edge.to)}`,
      );
    } else if (edge.kind === "WasDerivedFrom") {
      lines.push(
        `  ${escapeId(edge.from)} -->|derived from| ${escapeId(edge.to)}`,
      );
    } else if (edge.kind === "WasGeneratedBy") {
      lines.push(
        `  ${escapeId(edge.from)} ==>|generated by| ${escapeId(edge.to)}`,
      );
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
```

### 6.2 Team Task DAG Generator

Converts `AgentTeam` and active wave events into live DAG visualization:

```javascript
function generateTeamMermaid(teamDef, activeStatuses) {
  let lines = ["graph LR"];
  for (const agent of teamDef.agents) {
    const status = activeStatuses[agent.id] || "pending";
    lines.push(
      `  ${agent.id}["${agent.name || agent.id}<br/><i>${status}</i>"]:::status_${status}`,
    );
  }
  for (const agent of teamDef.agents) {
    for (const dep of agent.dependencies || []) {
      lines.push(`  ${dep} --> ${agent.id}`);
    }
  }
  return lines.join("\n");
}
```

### 6.3 Time-Travel Replay Bar UI Controls

- **Slider**: Range `[1..max_seq]` with live debounce ($150\text{ ms}$).
- **Step Buttons**: `◀ Previous Event`, `Next Event ▶`, `Current (Live)`.
- **Status Indicator**: Displays current sequence badge, timestamp in local time, and commit SHA.

---

## 7. Step-by-Step Implementation Tasks

- [x] **15.1 Canvas & Split-Pane Layout**:
  - Update `gateways/web/public/index.html` with a `#graph-panel` alongside `#messages`.
  - Add sidebar button `📊 Graph & DAG` and tab toggle in `#tab-bar`.
  - Add flex layout in `style.css` supporting full-width canvas or 50/50 split with chat.
- [x] **15.2 Mermaid SVG Canvas & Pan/Zoom**:
  - Implement canvas viewport with mouse drag pan, mouse wheel zoom, and double-click reset.
  - Wire `mermaid.render()` with theme reactivity (adapting colors to light/dark themes).
- [x] **15.3 Causality Graph & Why Explorer**:
  - Implement `fetchWhyGraph(urn, atSeq)` dispatching `rpc` call `catalogWhy`.
  - Render W3C PROV nodes with badges for git commit, model, and staleness status.
  - Implement click handler on SVG nodes to populate slide-out detail drawer.
- [x] **15.4 Interactive Time-Travel Scrubbing**:
  - Query `catalogHistory` for the entry to determine sequence min/max bounds.
  - Implement time scrubber UI with scrubbing slider, play/pause replay, and sequence badges.
- [x] **15.5 Live Team Task DAG Streaming**:
  - Listen to `team.event` WebSocket messages (`WaveStarted`, `AgentProgress`, `AgentCompleted`).
  - Animate active wave nodes in the DAG with pulsing CSS borders and progress indicators.
- [x] **15.6 Export & Documentation**:
  - Implement "💾 Export SVG" and "📋 Copy Mermaid Markdown" buttons.
  - Write unit tests in `gateways/web/src/visualizer.test.ts` verifying Mermaid generator contracts.

---

## 8. Acceptance Criteria

1. **Given** an artifact URN in the web interface, **when** opening the Graph visualizer, **then** it fetches and renders a valid Mermaid causality graph with distinct visual styles for Entities, Activities, and Agents.
2. **Given** a stale artifact, **when** inspecting the causal graph, **then** the invalidation path and root-cause git diff / parent deliverable are clearly highlighted in red.
3. **Given** the time-travel slider, **when** scrubbing back to sequence $K$, **then** the causal graph re-renders reflecting the exact state at sequence $K$.
4. **Given** an ongoing `AgentTeam` execution, **when** waves transition, **then** the DAG updates dynamically in real-time without requiring a page refresh.
5. **Given** any node in the SVG graph, **when** clicked, **then** the detail drawer slides out displaying URN, content hash, timestamps, and metadata.

---

## 9. Rollout and Rollback

- **Rollout**: Frontend and gateway update within `gateways/web`. No daemon database migrations or daemon binary changes required.
- **Rollback**: Revert `gateways/web/public/` and `gateways/web/src/` changes; core IPC is untouched.

---

## 10. Implementation Log with Deviations

| Date       | Task                              | Done | Deviation | Rationale                                                                                                                                                                      | Follow-up |
| ---------- | --------------------------------- | ---- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------- |
| 2026-10-05 | Plan Creation                     | Yes  | None      | Established Web Gateway visualizer plan                                                                                                                                        | —         |
| 2026-10-06 | Tasks 15.1–15.6 Implementation    | Yes  | None      | Implemented visualizer module, SVG pan/zoom, scrubber, live team stream, export, and tests                                                                                     | —         |
| 2026-10-06 | Implementation Review & Hardening | Yes  | None      | Fixed non-ASCII ID hashing collision prevention, guarded normalizeWhyToGraph against missing target_urn, handled RPC error banner, theme reactivity, and added edge case tests | Complete  |

---

## 11. Definition of Done

- All tasks 15.1–15.6 completed.
- `npm run typecheck` and `npm test` pass across the workspace.
- Visualizer successfully renders sample causality graphs and team DAGs.

---

## See also

- [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md)
- [Plan 09: DagScheduler petgraph Migration](2026-10-05-team-orchestration-09-dagscheduler-petgraph-migration.md)
- [Plan 10: Causality & Time-Travel Remote Surfaces](2026-10-05-freshness-evolution-10-causality-and-time-travel-surfaces.md)
- [Plan 14: bao-team Terminal Cockpit Interactive Time-Travel & Why Navigator](2026-10-05-team-orchestration-14-tui-time-travel-and-why-navigator.md)
- [Engineering Plans Index](INDEX.md)

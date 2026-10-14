# Plan 19: Episodic Memory Invalidation & Staleness Cases

> **Scope**: Implement an episodic memory logging pipeline that records architectural breakages, upstream dependency invalidations, and contract divergences into `MemoryStore` as concrete cause-and-effect incident cases (e.g. _"Upstream library X changed versioned types, causing downstream service Y build to fail"_).  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 16 (Cross-Project Asset Tracking), Plan 17 (Single-Daemon Fleet Event Bus), Plan 08/10 (Causality Graph & Why Trace)  
> **Blocks**: Plan 22 (Unified Cognitive & Deliverable Search Tool)

---

## 1. Executive Summary

When projects evolve in a multi-workspace fleet, upstream deliverables change frequently (e.g. `shared-sdk` updates `types.d.ts` or bumps an API schema). The reactive freshness engine (Plan 05) and cross-project federated catalog (Plan 16) flag downstream dependents as dirty or stale (`Status: Red`). The cross-workspace IPC event bus (Plan 17) broadcasts this invalidation instantly.

However, from an AI agent's cognitive perspective:

1. **Loss of Historical Incident Context**: Once a developer or sub-agent fixes the break, or when a new agent session starts, there is no narrative record of _why_ the breakage occurred or what patterns caused it.
2. **Repetitive Failure Modes**: Agents lack episodic recall of past incompatibilities, causing them to repeat similar incompatible API changes or misdiagnose recurring breakage patterns.
3. **Missing Narrative for Causality**: While `CausalityGraph` and `why` provide graph edge lists (`URN A -> URN B`), they do not generate a natural-language episodic memory case that agents can retrieve during reasoning or planning.

This plan introduces **Episodic Staleness & Invalidation Memory Cases**:

- **Incident Synthesizer**: When a deliverable transitions from `Fresh` (`Green`) to `Stale` (`Red`) due to an upstream invalidation, or when a team task fails during verification against a stale deliverable, an episodic incident synthesizer activates.
- **Narrative Formulation**: Synthesizes a structured incident case:
  - _Triggering Event_: Upstream URN and change type.
  - _Affected Dependent_: Downstream URN and project name.
  - _Causal Path_: Summary from the causality graph lineage.
  - _Impact / Symptom_: Invalidation or compile/test error message.
- **Episodic Memory Injection**: Persists into `MemoryStore` under `category: MemoryCategory::Fact` (or tagged `[incident]`) with high initial importance (`0.85`), linked to the causal event sequence ID.
- **Deduplication & Flap Dampening**: Prevents rapid repeated logging for the same causal failure through deduplication keys (`(upstream_urn, downstream_urn, event_seq)`).

---

## 2. Goals and Non-goals

### Goals

1. **Automated Episodic Case Generation**: Convert structural catalog invalidation and breakage events into rich natural-language episodic incident memories.
2. **Causal Explanation Enrichment**: Integrate with `CausalityGraph::trace_why()` to explain the precise propagation path in the synthesized memory.
3. **Deduplication & Flap Protection**: Avoid spamming `memory.jsonl` during rapid consecutive invalidations or temporary dirty states.
4. **Preserve Single-Writer Invariant**: The daemon synthesizes and stores incidents in the affected project workspace's `MemoryStore` (Cartridge Session); never pollutes Root Anchor unless of cross-project fleet scope.
5. **Agent Recall Readiness**: Format entries so that `MemorySearchTool` (and Plan 22's `UnifiedSearchTool`) immediately recall relevant past incidents when an agent asks "why did this fail?" or "have we encountered this breakage before?".

### Non-goals

- Recording transient file edits during active typing; incidents are only generated when formal deliverables are marked stale or team task verifications fail.
- Replacing the low-level SQLite event log; episodic memory provides human/LLM-readable narrative abstractions of events.

---

## 3. Touch Surface & Semantic Grouping

The implementation spans three primary semantic surfaces:

### A. Memory Engine Core (`baoclaw-core/src/engine/memory/`)

- `incidents.rs` _(new)_: Incident case synthesizer, template generator, and flap dampener.
- `store.rs`: Add support for incident-specific metadata tags and `upsert_incident` with unique incident hashes.
- `types.rs`: Define `EpisodicIncident` and `IncidentSeverity` (`Warning`, `Error`, `Critical`).

### B. Catalog & Causality Integration (`baoclaw-core/src/engine/catalog/`)

- `projection/mod.rs` & `projection/engine.rs`: Hook into status change listeners (`Green -> Red`) to trigger incident candidate evaluation.
- `history/causality.rs`: Provide high-level narrative summary method `describe_breakage_path(target_urn, root_cause_urn)` for the incident synthesizer.
- `federation/fleet_bus.rs`: On receiving internal fleet bus invalidations (Plan 17), trigger incident synthesis if local deliverables depend on the foreign asset.

### C. Team Task Verification & Testing (`baoclaw-core/`)

- `engine/team/executor.rs`: When a sub-agent task fails during build/test verification and an input deliverable is marked `Red`, synthesize a `BuildFailureIncident`.
- `tests/episodic_staleness_tests.rs` _(new)_: Hermetic integration tests verifying upstream deliverable change -> automatic episodic incident in `memory.jsonl`.
- `docs/INTERNALS.md`: Document episodic incident memory schema and retention rules.

---

## 4. Architecture & Data Flow

```text
       Workspace A (shared-sdk)                  Workspace B (web-client)
┌─────────────────────────────────────┐   ┌─────────────────────────────────────┐
│ Upstream deliverable updated:       │   │ Invalidation received via IPC bus   │
│ types.d.ts (v2 breaking signature)  │   │ or ReactiveFreshnessProjection      │
└──────────────────┬──────────────────┘   └──────────────────┬──────────────────┘
                   │                                         │
                   ▼ (IPC Event Bus - Plan 17)               ▼
         [CatalogEvent::Invalidated] ───► [Freshness State: Green -> Red]
                                                             │
                                                             ▼
                                              ┌──────────────────────────────┐
                                              │   Incident Synthesizer       │
                                              │                              │
                                              │  1. Check deduplication hash │
                                              │  2. Causality trace (Plan 08)│
                                              │  3. Synthesize narrative:    │
                                              │     "Incident: shared-sdk    │
                                              │      v2 breaking change      │
                                              │      invalidated client API" │
                                              └──────────────┬───────────────┘
                                                             │
                                                             ▼
                                              ┌──────────────────────────────┐
                                              │         MemoryStore          │
                                              │                              │
                                              │  category: "fact"            │
                                              │  source: "incident:<hash>"   │
                                              │  importance: 0.85            │
                                              │  content: "[STALENESS-CASE]  │
                                              │   Upstream shared-sdk... "   │
                                              └──────────────────────────────┘
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Incident Case Synthesizer

- [x] Implement `IncidentSynthesizer` in `baoclaw-core/src/engine/memory/incidents.rs`.
- [x] Define templates for common breakage scenarios:
  - Upstream deliverable version bump breaking downstream contracts (`[STALENESS-CASE]`).
  - Missing or pruned dependency in the causality graph (`CausalityGraph::describe_breakage_path`).
  - Task build/test failure with stale input deliverable (`[INCIDENT]`).
- [x] Add `IncidentFlapFilter`: cache recent incident hashes with a cooldown to prevent noise.

### Phase 2: Freshness & Causality Integration

- [x] In `CatalogStore::invalidate_recursive` and `record_staleness_incident`, emit incident synthesis when upstream deliverables invalidate downstream dependents.
- [x] Connect `describe_breakage_path` using `CausalityGraph` to populate human-readable dependency paths (e.g. `shared-sdk:types.d.ts -> auth-service:token.rs -> web-client:api.ts`).
- [x] In `FederatedCatalog` / `fleet_bus` subscriber (Plan 17), trigger incident generation via recursive invalidation of local dependents.

### Phase 3: Task Failure Analysis Hook

- [x] In `TeamExecutor`, if task execution fails:
  - Check if any input deliverables in task dependencies are currently stale (`is_dirty`).
  - If yes, append diagnostic error output to the episodic incident and record into `MemoryStore`.

### Phase 4: Integration Testing & Verification

- [x] Test incident generation when upstream mock deliverable is modified.
- [x] Verify deduplication: 10 repeated invalidations of the same deliverable result in exactly 1 incident record in `memory.jsonl`.
- [x] Verify `MemorySearchTool` successfully recalls the incident using natural language queries ("shared-sdk web-client").
- [x] Run `cargo check`, `cargo clippy`, and `cargo test`.

---

## 6. Acceptance Criteria

1. **Given** Project B depends on `urn:baoclaw:artifact:shared-sdk:types.d.ts`, **when** `shared-sdk` invalidates that deliverable, **then** Project B's `MemoryStore` gains an episodic incident entry describing the staleness cause and affected URN.
2. **Given** rapid invalidations of the same upstream dependency within 60 seconds, **when** processed, **then** only a single episodic memory entry is written to disk due to flap dampening.
3. **Given** a failed team task whose dependencies were stale, **when** the failure is handled, **then** the incident memory includes the specific error trace and recommended mitigation.

---

## 7. Rollout and Rollback

- **Rollout**: Additive cognitive feature. Emits warning logs on memory persistence failure without breaking project workflows.
- **Rollback**: Disable incident synthesis via `record_incidents: false` in `~/.baoclaw/config.json`.

---

## 8. Implementation Log with Deviations

| Date       | Task                                        | Done | Deviation | Rationale                                                                                                                                      | Follow-up                   |
| ---------- | ------------------------------------------- | ---- | --------- | ---------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------- |
| 2026-10-07 | Plan Specification                          | Yes  | None      | Initial plan definition                                                                                                                        | Proceed to Task 19.1        |
| 2026-10-07 | Phase 1: Incident Synthesizer & Flap Filter | Yes  | None      | Implemented `incidents.rs` with `EpisodicIncident`, `IncidentSeverity`, `IncidentFlapFilter`, and `IncidentSynthesizer`                        | Proceed to Phase 2          |
| 2026-10-07 | Phase 2: Causality & Invalidation Pipeline  | Yes  | None      | Added `describe_breakage_path` to `CausalityGraph`, wired `upsert_incident` into `MemoryStore`, wired invalidation incidents in `CatalogStore` | Proceed to Phase 3          |
| 2026-10-07 | Phase 3: Task Failure Analysis Hook         | Yes  | None      | Added `maybe_record_agent_failure_incident` in `TeamExecutor` across parallel, DAG, and step-by-step loops                                     | Proceed to Phase 4          |
| 2026-10-07 | Phase 4: Integration Tests & Docs           | Yes  | None      | Added 4 hermetic tests in `episodic_staleness_tests.rs` and documented in `docs/INTERNALS.md`                                                  | Verification & DoD complete |
| 2026-10-07 | Review & Hardening                          | Yes  | None      | Fixed UTF-8 char boundary truncation, extended stale check to projection Red verdicts, updated SKILL.md and TEAMS.md                           | Ready for commit            |

---

## 9. Definition of Done

- `IncidentSynthesizer` with flap dampening and narrative generation fully implemented.
- Seamless connection with `ReactiveFreshnessProjection` and `CausalityGraph`.
- Hermetic integration tests pass in CI.
- Updated `docs/INTERNALS.md`.

---

## 10. Planned vs As-Built Symbol Reconciliation

| Planned Symbol            | As-Built Symbol / File                                                 | Status    | Notes                                                                                                     |
| ------------------------- | ---------------------------------------------------------------------- | --------- | --------------------------------------------------------------------------------------------------------- |
| `history/causality.rs`    | `baoclaw-core/src/engine/catalog/history/graph.rs`                     | `RENAMED` | Causality graph algorithms consolidated in `history/graph.rs`                                             |
| `federation/fleet_bus.rs` | `baoclaw-core/src/engine/catalog/event_bus.rs`                         | `RENAMED` | Fleet event bus implemented in `catalog/event_bus.rs`                                                     |
| `BuildFailureIncident`    | `EpisodicIncident` in `baoclaw-core/src/engine/memory/incidents.rs:34` | `RENAMED` | Structured as general `EpisodicIncident`; aliased via `pub type BuildFailureIncident = EpisodicIncident;` |

---

## See also

- [Plan 16: Cross-Project Asset & Dependency Tracking](2026-10-05-freshness-evolution-16-cross-project-asset-dependency-tracking.md)
- [Plan 17: Live Daemon Internal Cross-Workspace Event Bus & IPC Broadcast](2026-10-07-fleet-evolution-17-cross-workspace-ipc-event-bus.md)
- [Plan 18: Auto-Decision Memory Extraction from Deliverables](2026-10-07-cognitive-memory-18-auto-decision-extraction.md)
- [Plan 22: Unified Cognitive & Deliverable Search Tool](2026-10-07-runtime-tools-22-unified-search-tool.md)

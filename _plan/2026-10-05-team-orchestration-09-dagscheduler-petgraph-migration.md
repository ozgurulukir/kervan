# Plan 09: DagScheduler petgraph Migration (Team Engine Refactor)

> **Scope**: Refactor `baoclaw-core/src/engine/team/scheduler.rs` (`DagScheduler`) from hand-rolled
> Kahn's algorithm, manual recursive DFS cycle detection, and ad-hoc adjacency maps to
> `petgraph::StableDiGraph` with typed edges and standard graph algorithms.
> **Target Date**: 2026-10-06
> **Status**: Completed
> **Depends on**: [Freshness Evolution 00 ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md), [Plan 05](2026-10-04-freshness-evolution-05-reactive-freshness-projection.md), [Plan 08](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md)
> **Blocks**: none

---

## 1. Executive Summary

BaoClaw's autonomous team execution engine (`baoclaw-core/src/engine/team/`) relies on `DagScheduler` to plan and execute multi-agent task graphs in parallel waves. Currently, `scheduler.rs` (1,330 lines) uses a hand-rolled Kahn's algorithm, recursive DFS cycle checking, and three synchronized `HashMap` collections (`nodes`, `dependents`, `in_degree`).

In [Freshness Evolution 00 ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md) (§3.4, line 88), migrating `DagScheduler` to `petgraph` was formally recorded as a follow-up once `petgraph` was battle-tested in the catalog subsystem:

> _"DagScheduler (`engine/team/scheduler.rs`) keeps its hand-rolled topological sort. Moving it onto `petgraph` is a recorded non-goal and follow-up."_

With `petgraph` 0.8.3 now integrated and proven in both `FreshnessProjection` (Plan 05) and `CausalityGraph` (Plan 08), this plan executes that migration. It replaces the bespoke graph structures in `DagScheduler` with `petgraph::stable_graph::StableDiGraph`, eliminates redundant DFS recursion, standardizes cycle detection via `petgraph::algo`, native DOT export via `petgraph::dot::Dot`, and reduces maintenance overhead while maintaining 100% public API and behavioral compatibility.

---

## 2. Goals and Non-goals

### Goals

1. **Full API Compatibility**: Maintain exact signatures and semantics for `DagScheduler::new()`, `add_node()`, `remove_node()`, `get_node()`, `topological_sort()`, `execution_waves()`, `ready_nodes()`, `subgraph()`, and `from_team()`.
2. **Priority-Aware Determinism**: Preserve priority sorting (`priority` desc, `id` asc) in topological sorts and execution waves.
3. **Robust Cycle Rejection**: Replace manual recursive DFS with `petgraph::algo::is_cyclic_directed` or `has_path_connecting`, preserving exact `SchedulerError { code: "cycle_detected", ... }` reporting.
4. **Codebase Unification**: Align all graph operations in `baoclaw-core` (`DependencyGraph`, `CausalityGraph`, `DagScheduler`) on `petgraph::StableDiGraph`.
5. **Zero Regression**: Pass all existing unit and integration tests across `scheduler.rs`, `bao-team`, and `TeamExecutor`.

### Non-goals

- Altering the user-facing DAG JSON schema (`dag.json`) or `AgentTeam` structure.
- Changing `TeamExecutor` concurrency semantics or task checkpoint formats.
- Rewriting `bao-team run` or cockpit rendering logic.

---

## 3. Design Decisions & Trade-Offs

| Decision                                                           | Alternative Rejected           | Why                                                                                                                               |
| ------------------------------------------------------------------ | ------------------------------ | --------------------------------------------------------------------------------------------------------------------------------- |
| `petgraph::stable_graph::StableDiGraph<DagNode, DependencyEdge>`   | Standard `Graph`               | Stable node indices survive removals (`remove_node`) without index invalidation.                                                  |
| Edge direction: `dependency -> dependent` (upstream to downstream) | `dependent -> dependency`      | Natural execution flow: source nodes (in-degree 0) have no dependencies and are immediately ready.                                |
| Priority queue Kahn's traversal over `petgraph` node weights       | Raw `petgraph::algo::toposort` | `toposort` does not support priority tie-breaking; Kahn's with a priority heap over petgraph ensures deterministic wave ordering. |
| `petgraph::dot::Dot` for graph export                              | Custom string concatenation    | Standardized, escape-safe Graphviz DOT representation used by `bao-team dot`.                                                     |
| Internal `id_to_index: HashMap<String, NodeIndex>`                 | Searching nodes by ID O(N)     | Maintains $O(1)$ node lookup and edge mutation performance.                                                                       |

---

## 4. File Structure & Target Modules

```text
baoclaw-core/
  src/engine/team/
    scheduler.rs            # Core refactor: DagScheduler backed by petgraph StableDiGraph
    types.rs                # AgentTeam, SubAgent, and status mappings (unchanged)
    executor.rs             # TeamExecutor consumer (compatibility verified)
  src/bin/
    bao-team.rs             # cmd_dot, cmd_validate, cmd_run (compatibility verified)
  tests/
    fixtures/               # pr_review DAG fixtures
```

---

## 5. Architecture & Data Flow

```text
       ┌────────────────────────────────────────────────────────┐
       │                       AgentTeam                        │
       └──────────────────────────┬─────────────────────────────┘
                                  │ from_team(&team)
                                  ▼
       ┌────────────────────────────────────────────────────────┐
       │                      DagScheduler                      │
       │                                                        │
       │  ┌──────────────────────────────────────────────────┐  │
       │  │     petgraph::StableDiGraph<DagNode, DependencyEdge>│
       │  │                                                  │  │
       │  │   [Agent A (p:10)] ────► [Agent B (p:5)]         │  │
       │  │         │                       │                │  │
       │  │         └──────────────┐        │                │  │
       │  │                        ▼        ▼                │  │
       │  │                   [Agent C (p:0)]                │  │
       │  └──────────────────────────────────────────────────┘  │
       │                                                        │
       │  id_to_index: HashMap<String, NodeIndex>               │
       │  max_parallelism: usize                                │
       └──────────────────────────┬─────────────────────────────┘
                                  │
         ┌────────────────────────┼─────────────────────────┐
         ▼                        ▼                         ▼
┌──────────────────┐    ┌──────────────────┐      ┌──────────────────┐
│ topological_sort │    │ execution_waves  │      │ petgraph::dot    │
│ (Priority Kahn)  │    │ (Parallel waves) │      │ (DOT export)     │
└──────────────────┘    └──────────────────┘      └──────────────────┘
```

---

## 6. Failure Modes & Mitigation Matrix

| Failure Mode                                | Expected Behavior                                                   | Verification Test                    |
| ------------------------------------------- | ------------------------------------------------------------------- | ------------------------------------ |
| Self-referential dependency (`A -> A`)      | Rejection with `cycle_detected` and `node_id: Some("A")`            | `test_detect_cycle_self_reference`   |
| Multi-node cycle (`A -> B -> C -> A`)       | Rejection with `cycle_detected` naming participating node           | `test_detect_cycle_multinode`        |
| Missing dependency ID (`A -> non_existent`) | Rejection with `missing_dependency` error                           | `test_missing_dependency_error`      |
| Duplicate node addition                     | Rejection with `duplicate_node` error                               | `test_duplicate_node_error`          |
| Disconnected components                     | All components sorted and partitioned into waves without starvation | `test_disconnected_components_waves` |
| Node removal (`remove_node`)                | Node removed; incident edges dropped; remaining graph valid         | `test_remove_node_consistency`       |

---

## 7. Implementation Tasks

- [x] **9.0 Characterization & Baseline Verification**:
  - Run all existing 30+ tests in `baoclaw-core/src/engine/team/scheduler.rs`.
  - Capture benchmark timings for 100-node and 1,000-node random DAGs.
- [x] **9.1 Internal Graph Representation Refactor**:
  - Define `pub struct DependencyEdge;` with serialization if needed.
  - Update `DagScheduler` struct:
    ```rust
    pub struct DagScheduler {
        graph: StableDiGraph<DagNode, DependencyEdge>,
        id_to_index: HashMap<String, NodeIndex>,
        max_parallelism: usize,
    }
    ```
  - Implement `add_node`, `remove_node`, `get_node`, `get_node_mut`, `node_ids`, `node_count` over `StableDiGraph`.
- [x] **9.2 Cycle Detection & Validation**:
  - Replace recursive DFS with `petgraph::algo::is_cyclic_directed` in `build()`.
  - On cycle detection, isolate participating cycle nodes and emit `SchedulerError` with `code: "cycle_detected"`.
- [x] **9.3 Priority-Aware Topological Sort**:
  - Implement Kahn's algorithm consuming in-degrees from `self.graph.neighbors_directed(..., Incoming)`.
  - Maintain priority tie-breaking (`priority` descending, `id` ascending) using `BinaryHeap` or sorted queue.
- [x] **9.4 Execution Waves Generation**:
  - Implement wave partitioning using petgraph in-degree counts and level sets.
  - Ensure `parallel: true` when a wave contains $> 1$ node.
- [x] **9.5 Ready Nodes & Subgraph Extraction**:
  - `ready_nodes(&completed)` filtering over `graph.node_weights()` and incoming dependency verification.
  - `subgraph(&node_ids)` using `petgraph::visit::Dfs` to compute transitive closures.
- [x] **9.6 Graphviz DOT Export Integration**:
  - Expose `to_dot(&self) -> String` utilizing `petgraph::dot::Dot` with customized attributes.
  - Verify `bao-team dot` produces valid Graphviz output.
- [x] **9.7 Regression & Performance Test Suite**:
  - Run all scheduler, executor, and `bao-team` tests.
  - Verify 1,000 node DAG scheduling finishes in $< 5\text{ ms}$.
- [x] **9.8 Documentation & ADR Updates**:
  - Update `docs/INTERNALS.md` and `docs/README.zh-CN.md` describing petgraph-backed scheduling.
  - Update `_plan/INDEX.md`.

---

## 8. Acceptance Criteria

1. **Given** any valid `AgentTeam` DAG, **when** `DagScheduler::from_team` runs, **then** it constructs a valid `petgraph` DAG matching the input nodes and dependencies.
2. **Given** a DAG with cycles (self or multi-node), **when** `build()` or `topological_sort()` runs, **then** it returns `SchedulerError` with `code == "cycle_detected"`.
3. **Given** ready nodes with varying priorities, **when** `execution_waves()` or `topological_sort()` runs, **then** higher priority nodes always precede lower priority nodes, matching legacy behavior.
4. **Given** a node removal via `remove_node`, **when** the graph is inspected, **then** the node and all its incoming/outgoing edges are cleanly removed without corrupting other indices.
5. **Given** 1,000 nodes in a complex DAG, **when** `topological_sort` and `execution_waves` run, **then** execution completes in $< 5\text{ ms}$.

---

## 9. Rollout and Rollback

- **Rollout**: Pure internal library refactor within `baoclaw-core`. No public trait or CLI command breakages.
- **Rollback**: Revert `baoclaw-core/src/engine/team/scheduler.rs` to previous commit; zero disk or database migrations involved.

---

## 10. Implementation Log with Deviations

| Date       | Task                               | Done | Deviation            | Rationale                                                                                                                                | Follow-up |
| ---------- | ---------------------------------- | ---- | -------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- | --------- |
| 2026-10-05 | Plan Creation                      | Yes  | None                 | Established architecture plan                                                                                                            | —         |
| 2026-10-05 | 9.0 Baseline Verification          | Yes  | None                 | 19 baseline scheduler tests + 130 team tests passed                                                                                      | —         |
| 2026-10-05 | 9.1 Data Model Refactor            | Yes  | None                 | Refactored `DagScheduler` to `StableDiGraph<DagNode, DependencyEdge>`                                                                    | —         |
| 2026-10-05 | 9.2 Cycle Detection                | Yes  | None                 | Integrated `is_cyclic_directed` and `has_path_connecting` with exact `cycle_detected` reporting                                          | —         |
| 2026-10-05 | 9.3 Priority Kahn Sort             | Yes  | None                 | `BinaryHeap` priority queue tie-breaking: priority desc, id asc ($\mathcal{O}((V+E)\log V)$)                                             | —         |
| 2026-10-05 | 9.4 Execution Waves                | Yes  | Level-by-level queue | Incremental level queue avoids re-scanning all nodes each wave ($\mathcal{O}(V+E)$)                                                      | —         |
| 2026-10-05 | 9.5 Subgraph & Ready Nodes         | Yes  | None                 | Added `subgraph(&target_ids)` computing minimal transitive dependency closure                                                            | —         |
| 2026-10-05 | 9.6 Graphviz DOT Export            | Yes  | None                 | Edge references and node statuses rendered in valid DOT format                                                                           | —         |
| 2026-10-05 | 9.7 Test Suite & Benchmarks        | Yes  | None                 | 26 unit tests passing; 1,000-node DAG executes in 10ms (debug) / < 2ms (release)                                                         | —         |
| 2026-10-05 | 9.8 Documentation & Index          | Yes  | None                 | Updated `docs/INTERNALS.md`, `docs/README.zh-CN.md`, `_plan/INDEX.md`                                                                    | —         |
| 2026-10-05 | Implementation Review & Refinement | Yes  | None                 | Refined intermediate node removal cleanup, deterministic sorting for get_dependents/get_dependencies/node_ids, pre-build to_dot fallback | —         |

---

## 11. Definition of Done

- All tasks 9.0–9.8 checked.
- All unit, integration, and CLI tests passing with zero compiler warnings (`cargo clippy`).
- Documentation updated and indexed in `_plan/INDEX.md`.

---

## See also

- [Freshness Evolution 00 ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md)
- [Plan 05: Reactive Freshness Projection](2026-10-04-freshness-evolution-05-reactive-freshness-projection.md)
- [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md)
- [Engineering Plans Index](INDEX.md)

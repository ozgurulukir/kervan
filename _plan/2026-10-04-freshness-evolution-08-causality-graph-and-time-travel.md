# Plan 8: Causality Graph and Time-Travel

> **Scope**: Answer "why is this entry stale" and "what did the catalog look like then" from the event log,
> implementing W3C PROV and OpenLineage lineage semantics over petgraph.
> **Target Date**: 2026-10-04
> **Status**: Implemented
> **Depends on**: [00](2026-10-04-freshness-evolution-00-overview-and-adr.md), 04 (05 optional)
> **Blocks**: none

## 1. Executive Summary

Adds read-only historical analysis over the SQLite event log from plan 04.

Adopting lineage modeling concepts from **OpenLineage** and **W3C PROV** (Apache-2.0):

1. **Provenance DAG**: Builds an in-memory directed acyclic graph in `petgraph` where artifact nodes connect via
   `wasDerivedFrom` edges (from `InputRef`s) and `wasGeneratedBy` edges (from causation/correlation run metadata).
2. **Root-Cause Explanation**: `bao-team catalog why <urn>` traverses the causal graph backwards (`Dfs` / shortest path)
   to pinpoint the exact source file or upstream deliverable change that triggered staleness.
3. **Time-Travel Replay**: `bao-team catalog history <urn>` lists version evolutions, and `--at <seq|timestamp>`
   reconstructs the exact catalog state at any point in the past using the pure `fold::apply` from plan 04.

## 2. Goals and Non-goals

### Goals

- Per-entry history with causal links.
- Explanatory causal chains from a stale entry back to the change that invalidated it.
- Deterministic catalog state reconstruction at a past sequence position or timestamp.

### Non-goals

- Writing or rewriting past events (history is immutable and read-only).
- Exposing heavy new IPC or `CatalogTool` surface unless the cost is minimal (YAGNI; decide in task 8.6).
- Persisting the graph to disk (it is fast to construct on-demand from the event log).

## 3. Design Decisions

| Decision                                            | Alternative rejected  | Why                                              |
| --------------------------------------------------- | --------------------- | ------------------------------------------------ |
| `petgraph::StableDiGraph` with W3C PROV semantics   | Hand-rolled adjacency | Standard provenance vocabulary; tested traversal |
| `petgraph::algo::astar`/`Dfs` for `why` chains      | Custom BFS            | Standard shortest-path algorithms                |
| Replay through plan 04's `fold::apply`              | Separate replay code  | Single source of truth; zero divergence risk     |
| Timestamp → sequence via `recorded_at` index lookup | Full table scan       | Bounded logarithmic lookup                       |
| Read-only DB connection (`SQLITE_OPEN_READ_ONLY`)   | Normal connection     | Cannot mutate storage by construction            |

## 4. File Structure

```text
baoclaw-core/src/engine/catalog/history/
  graph.rs      CausalityGraph (petgraph) build + queries (wasDerivedFrom, wasGeneratedBy)
  replay.rs     state_at(seq | timestamp) via fold::apply
  render.rs     text and JSON rendering
baoclaw-core/src/bin/bao-team.rs   catalog history | why
```

## 5. Failure Modes

| Failure                            | Behavior                              | Test              |
| ---------------------------------- | ------------------------------------- | ----------------- |
| Unknown URN                        | Actionable error naming the URN       | Error test        |
| `--at` before the first event      | Empty state, explicit message         | Boundary test     |
| `--at` beyond head                 | Clamp to head with a notice           | Boundary test     |
| Cyclic `causation_id` data         | Detected via graph; reported, no hang | Corrupt-data test |
| Missing upstream event             | Chain stops with a "pruned" marker    | Gap test          |
| DB opened read-only fails to write | Rejected by SQLite; asserted          | Read-only test    |

## 6. Implementation Tasks

- [x] **8.0 Characterization.** Pin current `catalog get` output; add fixtures for diamond and chain event logs.
- [x] **8.1 Graph build.** Nodes are events/runs; edges from `InputRef` (`wasDerivedFrom`) and `causation_id`
      (`wasGeneratedBy`). Reject cycles with `has_path_connecting`.
- [x] **8.2 Replay.** `state_at` reuses `fold::apply`; verify equality with live state at head.
- [x] **8.3 History command.** `bao-team catalog history <urn> [--json]` listing events with sequence, time and cause.
- [x] **8.4 Why command.** `bao-team catalog why <urn>` prints the shortest causal chain to the root cause.
- [x] **8.5 Time-travel flag.** `--at <seq|timestamp>` on `get`, `list` and `history`.
- [x] **8.6 Surface decision.** Expose through IPC or `CatalogTool` only if it reuses existing methods with near-zero
      new code; otherwise record as a deviation and defer. Read-only tools must set `is_read_only()` and
      `is_concurrency_safe()` to `true`.
- [x] **8.7 Docs.** `docs/INTERNALS.md`, `docs/TEAMS.md`, zh-CN mirror, docs README index.

## 7. Acceptance Criteria

1. **Given** any event log, **when** `state_at(head)` runs, **then** it equals the live store state.
2. **Given** a three-level dependency chain with an upstream change, **when** `why` runs on the leaf, **then** it
   prints the chain leaf → root with sequence numbers and causation ids.
3. **Given** `--at <seq>`, **when** the command runs, **then** output matches the state recorded at that
   sequence and the database is unchanged (checked via `PRAGMA data_version`).
4. **Given** a corrupt cyclic causation, **when** `why` runs, **then** it terminates with a reported cycle error.
5. **Given** 100k events, **when** `history` runs for one URN, **then** it completes in under 500 ms (measured and
   logged).

## 8. Test Plan

- Unit: graph build, chain extraction, boundary conditions.
- Property: replay at every sequence of a random log equals incremental fold.
- CLI golden tests on tempdir databases; hermetic.

## 9. Rollout and Rollback

- Rollout: additive CLI subcommands.
- Rollback: revert the binary; no data format change.

## 10. Risks

| Risk                                               | Mitigation                                             |
| -------------------------------------------------- | ------------------------------------------------------ |
| Large logs make graph build slow                   | Build only the subgraph reachable from the queried URN |
| Time-travel misread as authoritative after pruning | Pruned marker in output                                |

## 11. Observability

Duration and event count logged per command at `debug` level.

## 12. Open Questions

- OQ1: Do we want IPC or tool exposure now, or only the CLI (task 8.6)?

## 13. Implementation Log with Deviations

| Date       | Task    | Done      | Deviation                          | Rationale                                                                                              | Follow-up                                            |
| ---------- | ------- | --------- | ---------------------------------- | ------------------------------------------------------------------------------------------------------ | ---------------------------------------------------- |
| 2026-10-05 | 8.0–8.5 | Completed | None                               | Pure fold replay and petgraph W3C PROV graph implemented                                               | —                                                    |
| 2026-10-05 | 8.6     | Completed | CLI & library first, defer daemon  | CLI read-only SQLite access directly satisfies time-travel without daemon JSON-RPC protocol expansion  | Evaluate IPC exposure if UI needs remote time-travel |
| 2026-10-05 | 8.7     | Completed | None                               | Docs, zh-CN mirror, TEAMS.md, and test suite added                                                     | —                                                    |
| 2026-10-05 | Review  | Completed | Hardened traversal & causation IDs | Fixed multi-level chain traversal, preserved causation IDs on all steps, added unknown URN & gap tests | —                                                    |

## 14. Definition of Done

- All tasks checked; criteria 1–5 verified with command output.
- Docs and zh-CN mirror updated; deviations recorded.

## See also

- [00 Overview and ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md)
- [Plan 04: Event-Sourced Catalog](2026-10-04-freshness-evolution-04-event-sourced-catalog.md)
- [Plan 05: Reactive Freshness Projection](2026-10-04-freshness-evolution-05-reactive-freshness-projection.md)
- [Catalog Plans Index](INDEX.md)

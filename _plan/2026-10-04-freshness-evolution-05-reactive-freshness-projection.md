# Plan 5: Reactive Freshness Projection

> **Scope**: Maintain a continuously updated freshness view so verdicts are O(1) and do not read files on the warm
> path, incorporating incremental computation (Red-Green algorithm with early cutoff).
> **Target Date**: 2026-10-04
> **Status**: Implemented
> **Depends on**: [00](2026-10-04-freshness-evolution-00-overview-and-adr.md), 04, 07
> **Blocks**: 08 (optional)

## 1. Executive Summary

Fixes G9 and the in-memory half of G7. A `FreshnessProjection` consumes the resumable event watch (plan 07) as its
single tailing mechanism, keeps a dependency graph in `petgraph`, and watches source files with `notify`.

Adapting the **Red-Green algorithm with early cutoff** from **Salsa** (`salsa-rs`, Apache-2.0 / MIT):

1. **Red-Green Status**: A verdict is either `Green` (`Known(Fresh)`), `Red` (`Known(Stale)`), or `Yellow`
   (`NeedsRecheck`).
2. **Early Cutoff**: When a source change triggers a recheck, if the newly computed content hash or git tree hash
   matches the previous record, the entry is immediately marked `Green` and downstream invalidation is **cut off**,
   sparing all downstream dependents from costly token or build re-evaluations.
3. **Durability Tiers**: Inputs are tagged with durability levels (`High` for tool schemas/prompts, `Low` for
   workspace files) to skip irrelevant checks during rapid agent iterations.
4. **Shared Engine**: Rechecks run lazily through one shared `FreshnessEngine` instance stored directly on the store,
   preserving git diff memoization across calls.

## 2. Goals and Non-goals

### Goals

- Warm verdict < 1 ms p99 at 10k entries, with zero file reads on the warm path.
- A source change flips affected verdicts within debounce + ε.
- Early cutoff halts cascading invalidation when outputs remain byte-identical.
- Cycles are rejected at edge insertion time.
- Offline CLI keeps working in on-demand mode without a background watcher.

### Non-goals

- Persisting transient projection verdicts (they are deterministically rebuildable from events).
- Watching the entire filesystem tree outside repository roots.
- Automatic background re-generation of stale artifacts (policy stays in the executor).

## 3. Design Decisions

| Decision                                                                 | Alternative rejected         | Why                                                 |
| ------------------------------------------------------------------------ | ---------------------------- | --------------------------------------------------- |
| Red-Green status with Salsa-style early cutoff                           | Eager full-tree invalidation | Cuts off redundant recomputations when hashes match |
| `petgraph::StableDiGraph` + `Dfs`/`Reversed` for downstream closure      | Hand-rolled scan             | Tested algorithms; stable indices survive removals  |
| `has_path_connecting` for cycle rejection                                | Detect cycles later          | Fail fast at edge insertion                         |
| `notify` 8.2 + `notify-debouncer-full` 0.5                               | `notify` 9 rc, polling       | Stable release; coalesced events                    |
| `globset` compiled scope matching                                        | `glob` per call              | Compile once, match many                            |
| `DelayQueue` for TTL expiry                                              | Per-entry timers             | Single timing wheel                                 |
| `FreshnessEngine` as a store field                                       | New engine per call          | Makes diff memoization work (G9)                    |
| `if_stale` requires `Known(Fresh)` younger than `max_verdict_age` (60 s) | Trust any `Fresh`            | A false "fresh" is a correctness bug                |

## 4. File Structure

```text
baoclaw-core/src/engine/catalog/projection/
  mod.rs        FreshnessProjection, Verdict (Green/Yellow/Red), generation counter
  graph.rs      DependencyGraph over petgraph, cycle rejection, early cutoff
  watcher.rs    notify wiring, static-prefix extraction, ignore filter
  checker.rs    FreshnessChecker trait + engine-backed impl
```

## 5. Atomicity and Failure Modes

| Failure                             | Behavior                                     | Test                   |
| ----------------------------------- | -------------------------------------------- | ---------------------- |
| Watcher overflow or `need_rescan`   | Mark all verdicts `NeedsRecheck` (Yellow)    | Overflow simulation    |
| inotify limit or ENOSPC             | Warn once; degrade to on-demand mode         | Injected watcher error |
| Concurrent checks of one URN        | Single-flight; one checker call              | Counting-checker test  |
| Event arrives during a recheck      | Generation counter discards the stale result | Race test              |
| Watch resumption gap                | Plan 07 watch resumes from DB checkpoint     | Covered in plan 07     |
| `.git/HEAD`, `refs`, `index` change | Artifact verdicts become `NeedsRecheck`      | Git-ref test           |

## 6. Implementation Tasks

- [x] **5.0 Characterization tests.** Pin current `check_freshness` and `find_freshness_by_path` results; add a
      test for G9 (engine cache hits across calls).
- [x] **5.1 Dependencies.** Add `petgraph` 0.8.3, `notify` 8.2.0, `notify-debouncer-full` 0.5.0, `globset` 0.4 and
      `tokio-util` 0.7 (`time`). Add `ATTRIBUTION.md` rows.
- [x] **5.2 Checker seam.** `FreshnessChecker` trait so tests count calls without file I/O. Make the engine a
      `CatalogStore` field (fixes G9).
- [x] **5.3 Graph & Early Cutoff.** Build from `InputRef`s; downstream closure with `Dfs` on `Reversed`; reject cycles
      with `CatalogError::DependencyCycle`. Implement Salsa-style early cutoff: if hash unchanged, revalidate to Green
      without invalidating downstream.
- [x] **5.4 Projection.** Verdict map, generation counter, per-URN single-flight recheck, invalidation cascade from
      the graph (persisted `EntryInvalidated` events come from plan 04's batch append).
- [x] **5.5 Watcher.** Watch the static prefixes of `scope_paths` only, filtered through `ignore`; 300 ms debounce.
- [x] **5.6 Git and TTL.** `.git` changes mark artifacts `NeedsRecheck`; `DelayQueue` expires TTL entries.
- [x] **5.7 Reconciliation.** Periodic sweep (default 10 min) re-verifies a sample and logs drift.
- [x] **5.8 Modes.** `OnDemand` (no watcher) for the CLI; `Reactive` for the daemon.
- [x] **5.9 Benchmarks.** Warm verdict latency at 10k entries; assert zero file reads via the counting checker.
- [x] **5.10 Docs.** `docs/INTERNALS.md`, `docs/TEAMS.md`, zh-CN mirror, docs README index.

## 7. Acceptance Criteria

1. **Given** 10k entries and a warm projection, **when** 1k verdicts are requested, **then** p99 < 1 ms and the
   counting checker reports zero calls.
2. **Given** an upstream file edit that produces identical content hash (e.g. whitespace), **when** recheck runs,
   **then** the entry turns Green and downstream dependents are NOT invalidated (early cutoff verified).
3. **Given** a watched source file change, **when** it changes, **then** its dependents report `NeedsRecheck` within 5 s
   (real `notify`, Linux only, polling up to 5 s).
4. **Given** an edge that would create a cycle, **when** it is added, **then** `DependencyCycle` is returned and the
   graph is unchanged.
5. **Given** 50 concurrent checks of one URN, **when** they run, **then** the checker is called once.
6. **Given** a `Known(Fresh)` verdict older than `max_verdict_age`, **when** `if_stale` gating runs, **then** it
   rechecks instead of skipping.
7. **Given** a watcher overflow, **when** the next verdict is requested, **then** it is `NeedsRecheck`.
8. The CLI in `OnDemand` mode returns the same verdicts as the daemon for the same inputs.

## 8. Test Plan

- Unit: graph closure on a diamond, chain and wide fan-out; cycle rejection; early cutoff assertion; generation discard.
- Property: projection verdicts equal a from-scratch recompute after any event sequence.
- Integration: real-`notify` test (Linux, tempdir, bounded polling, no fixed sleeps).
- Hermetic: tempdirs; watcher tests skip with a message if inotify is unavailable.

## 9. Rollout and Rollback

- Rollout: `Reactive` mode behind `catalog.reactive = true`, default on after one release of soak.
- Rollback: set `catalog.reactive = false`; behavior returns to on-demand checks.

## 10. Risks

| Risk                          | Mitigation                                    |
| ----------------------------- | --------------------------------------------- |
| inotify watch exhaustion      | Static prefixes only; degrade on error        |
| Missed filesystem event       | Reconciliation sweep; `max_verdict_age` bound |
| Projection drift from the log | Property test; sweep logs drift               |

## 11. Observability

Gauges: verdict map size, `NeedsRecheck` count, watcher mode. Counters: rechecks, early cutoff halts, single-flight hits,
overflows, drift detections.

## 12. Open Questions

- OQ1: Is 60 s the right `max_verdict_age` default for `if_stale` gating?

## 13. Implementation Log with Deviations

| Date       | Task                           | Done | Deviation                   | Rationale                                                                                                                      | Follow-up |
| ---------- | ------------------------------ | ---- | --------------------------- | ------------------------------------------------------------------------------------------------------------------------------ | --------- |
| 2026-10-05 | 5.0 Characterization & G9 test | Done | None                        | Added tests covering memoized diff cache across calls                                                                          | —         |
| 2026-10-05 | 5.1 Dependencies               | Done | None                        | Added petgraph, notify, notify-debouncer-full, globset, tokio-util                                                             | —         |
| 2026-10-05 | 5.2 Checker seam               | Done | None                        | FreshnessChecker trait + EngineFreshnessChecker + MockFreshnessChecker                                                         | —         |
| 2026-10-05 | 5.3 Graph & Early Cutoff       | Done | None                        | StableDiGraph, cycle rejection with DependencyCycle, early cutoff                                                              | —         |
| 2026-10-05 | 5.4 Projection                 | Done | Added `get_verdict_in_root` | Allows per-invocation workspace root resolution in store freshness queries                                                     | —         |
| 2026-10-05 | 5.5 Watcher                    | Done | Captured Tokio Handle       | Debouncer loop runs on dedicated OS thread; Handle::current required to dispatch Tokio tasks                                   | —         |
| 2026-10-05 | 5.6 Git & TTL                  | Done | None                        | DelayQueue in TtlManager, GitStateChanged on HEAD/refs/index                                                                   | —         |
| 2026-10-05 | 5.7 Reconciliation             | Done | None                        | Periodic sweep over sample entries healing detected drift                                                                      | —         |
| 2026-10-05 | 5.8 Modes                      | Done | None                        | CatalogConfig.reactive = true; OnDemand vs Reactive mode                                                                       | —         |
| 2026-10-05 | 5.9 Benchmarks                 | Done | None                        | 10k entries warm lookup p99 < 1 ms with 0 file reads                                                                           | —         |
| 2026-10-05 | 5.10 Docs                      | Done | None                        | Updated INTERNALS.md, TEAMS.md, README.zh-CN.md, _plan/INDEX.md                                                                | —         |
| 2026-10-05 | Review & Hardening             | Done | Lock scoping & drift fix    | Tightly scoped locks with batch increment_generations, normalized Windows separators, eliminated false drift on Yellow entries | —         |

## 14. Definition of Done

- All tasks checked; acceptance criteria verified with command output.
- Benchmarks recorded in the log; docs and zh-CN mirror updated.

## 15. Planned vs As-Built Symbol Reconciliation

| Planned Symbol                | As-Built Symbol / File                                                          | Status     | Notes                                                                                                                                                                                                 |
| ----------------------------- | ------------------------------------------------------------------------------- | ---------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Reversed`                    | `petgraph::visit::Reversed`                                                     | `ARTIFACT` | Third-party `petgraph` adapter named in the plan text; not referenced by the implementation (downstream closure uses `petgraph::visit::Dfs` in `baoclaw-core/src/engine/catalog/projection/graph.rs`) |
| `ReactiveFreshnessProjection` | `FreshnessProjection` in `baoclaw-core/src/engine/catalog/projection/mod.rs:36` | `RENAMED`  | Implemented as `FreshnessProjection`; no code alias kept — the rename mapping is documented here only                                                                                                 |

## See also

- [00 Overview and ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md)
- [Plan 07: Resumable Event Watch](2026-10-04-freshness-evolution-07-resumable-event-watch.md)
- [Plan 2: Staleness Detection & Freshness Engine](2026-09-12-staleness-detection-and-freshness-engine.md)
- [Catalog Plans Index](INDEX.md)

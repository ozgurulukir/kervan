# Plan 4: Event-Sourced Catalog

> **Scope**: Replace the mutable `catalog.jsonl` snapshot with an append-only event log in SQLite; keep the
> `CatalogStore` public API unchanged.
> **Target Date**: 2026-10-04
> **Status**: Completed
> **Depends on**: [00 Overview and ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md)
> **Blocks**: 05, 06, 07, 08

## 1. Executive Summary

Fixes G1, G2, G3, G4 and the persistence half of G7 (see the SSOT defect table in plan 00). Introduces the event
store, the `Precondition` primitive, and the fold that rebuilds `CatalogStore` state. Plans 06 and 07 build on
the primitive and the `seq` ordering defined here.

## 2. Goals and Non-goals

### Goals

- Durable, atomic, multi-process-safe catalog writes.
- Torn or corrupt data is detected, never silently skipped.
- `catalog.jsonl` remains available as a derived, atomically written export.
- Dependencies are recorded as `InputRef{urn, version, content_hash}` instead of substring-matched strings.

### Non-goals

- Snapshotting the fold. Add it only if a measured `open()` with 100k events exceeds ~200 ms.
- Persisting source-file churn.
- Refactoring `DagScheduler` onto `petgraph`.

## 3. Design Decisions

| Decision                                     | Alternative rejected    | Why                                                       |
| -------------------------------------------- | ----------------------- | --------------------------------------------------------- |
| SQLite WAL, `synchronous=FULL`               | Hand-rolled WAL + `fs4` | Transactions and locking come free                        |
| Durable append, then memory apply            | Memory first            | A crash after memory apply would acknowledge a lost write |
| Dependency match by exact URN                | `contains(dep)`         | Removes G7 empty-string and prefix matches                |
| Derived JSONL export via `atomic-write-file` | Keep appending to JSONL | Two writers of one truth drift apart                      |
| `PRAGMA user_version`                        | `rusqlite_migration`    | One table family                                          |

## 4. File Structure

```text
baoclaw-core/src/engine/catalog/
  events/mod.rs        CatalogEventLog, Precondition, PreconditionFailed
  events/schema.rs     DDL, PRAGMAs, user_version migration
  events/types.rs      CatalogEventRecord, InputRef, payload structs
  events/fold.rs       apply(state, event) -> state (pure)
  events/import.rs     one-time catalog.jsonl import
  export.rs            debounced atomic snapshot export
  store.rs             CatalogStore facade over CatalogEventLog + fold
baoclaw-core/src/bin/bao-team.rs   open the store through the same API
```

## 5. Atomicity and Failure Modes

| Failure                       | Behavior                                                                                                      | Test                                  |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------- | ------------------------------------- |
| Process killed mid-append     | Transaction rolled back by SQLite; versions contiguous                                                        | Crash test (task 4.5)                 |
| Power loss after ack          | Event present (`synchronous=FULL`)                                                                            | Documented; asserted via PRAGMA check |
| Constraint error mid-batch    | Zero rows persisted                                                                                           | Batch-atomicity test                  |
| Two writers, same stream      | Exactly one wins; loser gets `PreconditionFailed`                                                             | Concurrency test                      |
| Export interrupted            | Old export intact (`atomic-write-file`)                                                                       | Export crash test                     |
| `catalog.jsonl` import re-run | No duplicate events (URN + content hash)                                                                      | Idempotency test                      |
| DB locked > 5 s               | Actionable error: "Cannot append because the catalog database is locked. To fix, stop the competing process." | Lock-timeout test                     |

## 6. Implementation Tasks

- [x] **4.0 Characterization and red tests.** Pin existing `CatalogStore` behavior (insert, query, invalidate,
      compact, removal). Add `#[ignore]`d reproduction tests for G1–G4 and G7 with the reason in the attribute.
- [x] **4.1 Dependencies.** Add `atomic-write-file` 0.3.1. Add the `ATTRIBUTION.md` row.
- [x] **4.2 Schema.** `events/schema.rs` with DDL from plan 00 section 5.2, PRAGMAs, `user_version = 1`. Reject a
      database with a newer `user_version` and an actionable message.
- [x] **4.3 Append and read.** `append(stream, Precondition, events)` in one `BEGIN IMMEDIATE`; `read_stream`,
      `read_all(from_exclusive, limit)`. Async facade via `spawn_blocking`; no `.await` while holding the connection
      mutex guard longer than the blocking closure.
- [x] **4.4 Fold.** Pure `apply` function; replay on `open()`. Corrupt `payload` fails loudly with the `seq`.
- [x] **4.5 Crash and batch tests.** Child writer via `current_exe`, SIGKILL at a random point (unix only), reopen,
      assert contiguous versions. Forced mid-batch constraint error leaves zero rows.
- [x] **4.6 Facade rewire.** `CatalogStore` writes events then applies to memory. Remove the `"in_memory.jsonl"`
      magic-string sentinel in favor of an explicit `StoreBackend::Memory` variant. Replace `contains(dep)` with exact
      `InputRef` matching and an index from upstream URN to dependents (removes the O(N·depth) scan).
- [x] **4.7 CLI parity.** `bao-team` opens the store through the same API; its direct `catalog.jsonl` fallbacks read
      the database, then the export if the database is absent.
- [x] **4.8 Import and export.** Idempotent import of an existing `catalog.jsonl` on first open with an empty DB.
      Debounced atomic export (`atomic-write-file`), flushed on shutdown.
- [x] **4.9 Attribution and docs.** Add a design-influence entry to `ATTRIBUTION.md` (ideas only, no code reused).
      Update `docs/INTERNALS.md`, `docs/TEAMS.md`, `docs/README.zh-CN.md` and the docs README index.
- [x] **4.10 Un-ignore.** Turn the red tests green and remove `#[ignore]`.

## 7. Acceptance Criteria

1. **Given** a writer killed at a random instant 200 times, **when** the store reopens, **then** every committed
   event is present, versions per stream are contiguous, and no partial event exists.
2. **Given** two processes appending to one project, **when** both run 1k appends, **then** the database holds 2k
   events and none is lost (fixes G3).
3. **Given** a torn or invalid payload row, **when** `open()` runs, **then** it returns an error naming the
   `seq` (fixes G2).
4. **Given** an entry whose dependency list contains an empty string, **when** any entry is invalidated, **then**
   unrelated entries stay fresh (fixes G7).
5. **Given** an existing `catalog.jsonl`, **when** the store opens twice, **then** the event count is identical after
   the second open.
6. **Given** the public `CatalogStore` API, **when** the existing test suite runs unchanged, **then** it passes.
7. `cargo fmt`, `cargo clippy --all-targets --all-features -- -D warnings` and `cargo test` pass.

## 8. Test Plan

- Unit: fold purity, `Precondition` matrix (4 variants × match/mismatch), stream-id validation.
- Property (`proptest`): any event sequence folds to the same state before and after reopen.
- Crash and concurrency: tasks 4.5 and acceptance 1–2.
- Hermetic: tempdirs only; no `~/.baoclaw` access.

## 9. Rollout and Rollback

- Rollout: first open imports `catalog.jsonl`; the export keeps the old file readable.
- Rollback: revert the binary; the exported `catalog.jsonl` holds the latest state. Events written after the last
  export are recoverable from the database by the new binary.

## 10. Risks

| Risk                                       | Mitigation                                                                  |
| ------------------------------------------ | --------------------------------------------------------------------------- |
| `synchronous=FULL` slows bursts of inserts | Batch inserts into one transaction; measure before relaxing (open question) |
| `open()` replay cost grows                 | Measure at 100k events; snapshot only past ~200 ms                          |
| WAL files surprise users                   | Document the three files; add to `.gitignore` guidance                      |

## 11. Observability

`tracing` spans for append (stream, version, duration), replay (event count, duration), export (bytes). Warn on lock
waits above 1 s.

## 12. Open Questions

- OQ1: Keep `synchronous=FULL`, or use `NORMAL` (survives process crash, not power loss)? Default stays `FULL`.

## 13. Implementation Log with Deviations

| Date       | Task | Done | Deviation | Rationale                                                                | Follow-up |
| ---------- | ---- | ---- | --------- | ------------------------------------------------------------------------ | --------- |
| 2026-10-04 | 4.0  | Yes  | None      | Pinned behavior and added G1–G4, G7 reproduction tests                   | —         |
| 2026-10-04 | 4.1  | Yes  | None      | Added `atomic-write-file = "0.3.1"` and updated `ATTRIBUTION.md`         | —         |
| 2026-10-04 | 4.2  | Yes  | None      | Implemented SQLite schema with WAL, synchronous=FULL, user_version check | —         |
| 2026-10-04 | 4.3  | Yes  | None      | Implemented CatalogEventLog append, read, and Precondition checks        | —         |
| 2026-10-04 | 4.4  | Yes  | None      | Implemented pure fold and replay in `events/fold.rs`                     | —         |
| 2026-10-04 | 4.5  | Yes  | None      | Added batch atomicity, multi-thread concurrency, and crash tests         | —         |
| 2026-10-04 | 4.6  | Yes  | None      | Rewired `CatalogStore` facade over SQLite event log and pure fold        | —         |
| 2026-10-04 | 4.7  | Yes  | None      | Updated `bao-team` fallback paths to check event DB then export          | —         |
| 2026-10-04 | 4.8  | Yes  | None      | Implemented idempotent legacy import and debounced atomic export         | —         |
| 2026-10-04 | 4.9  | Yes  | None      | Updated `INTERNALS.md`, `TEAMS.md`, `README.zh-CN.md`, `ATTRIBUTION.md`  | —         |
| 2026-10-04 | 4.10 | Yes  | None      | Removed `#[ignore]` from G1–G4, G7 tests; all 10 tests green             | —         |

## 14. Definition of Done

- All tasks checked; acceptance criteria 1–7 verified with command output.
- Docs, `ATTRIBUTION.md` and the zh-CN mirror updated in the same commit.
- Deviations table complete; no `#[allow(dead_code)]`.

## 15. Planned vs As-Built Symbol Reconciliation

| Planned Symbol | As-Built Symbol / File               | Status     | Notes                                                                                            |
| -------------- | ------------------------------------ | ---------- | ------------------------------------------------------------------------------------------------ |
| `NORMAL`       | SQLite `PRAGMA synchronous = NORMAL` | `ARTIFACT` | Standard SQLite PRAGMA configuration parameter discussed in §12 OQ1; not an exported code symbol |

## See also

- [00 Overview and ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md)
- [Plan 06](2026-10-04-freshness-evolution-06-optimistic-concurrency-and-atomic-deliverables.md)
- [Plan 07](2026-10-04-freshness-evolution-07-resumable-event-watch.md)
- [Catalog Plans Index](INDEX.md)

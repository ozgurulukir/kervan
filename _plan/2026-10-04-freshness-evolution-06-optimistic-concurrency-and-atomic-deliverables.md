# Plan 6: Optimistic Concurrency and Atomic Deliverables

> **Scope**: Make deliverable persistence conflict-safe and crash-safe using the conditional `Compare` primitive from
> plan 04, inspired by etcd Txn compares and NATS JetStream sequence preconditions.
> **Target Date**: 2026-10-04
> **Status**: Complete
> **Depends on**: [00](2026-10-04-freshness-evolution-00-overview-and-adr.md), 04
> **Blocks**: none

## 1. Executive Summary

Fixes G5 and G6. Plan 04 supplies the primitive (`Precondition`); this plan integrates it into the deliverable
path in `maybe_persist_agent_artifact` (`engine/team/executor.rs`) and `NamingTemplateEngine::update_pointer`. It is a
separate plan because it changes agent-visible behavior (conflict outcomes), file layout and the pointer protocol.

Artifact URNs change per commit, so they cannot identify a logical deliverable. The stable identity is the declared
`output_file` pointer path, giving streams `deliverable/<project_slug>/<pointer_rel_path>`.

Adopting conditional compare transactions from **etcd** (`Txn` / `Compare`) and **NATS JetStream** (`Expected-Sequence`):

1. Agents capture the `base_version` of deliverables at task start.
2. Deliverable persistence calls `append_if` with a compare condition asserting the stream is still at `base_version`.
3. Multi-agent races are resolved safely without lost updates.

## 2. Goals and Non-goals

### Goals

- Two agents writing the same deliverable never silently overwrite each other.
- A reader never sees a missing or partial pointer target.
- Produced content is never discarded on conflict.

### Non-goals

- Automatic three-way semantic merging of deliverable contents.
- Distributed locking across separate machines.

## 3. Design Decisions

| Decision                                         | Alternative rejected      | Why                                         |
| ------------------------------------------------ | ------------------------- | ------------------------------------------- |
| Deliverable streams keyed by pointer path        | Key by URN                | URNs change per commit                      |
| `compares: Vec<Compare>` on append (additive)    | Separate transactions     | Multi-stream check-and-write must be atomic |
| `atomic-write-file` for versioned files          | `tokio::fs::write`        | Atomic, fsynced                             |
| Temp symlink + `rename` over pointer (std only)  | `remove_file` + `symlink` | No window without a pointer                 |
| DB is truth, pointer is repairable derived state | Pointer is truth          | A crash between steps stays recoverable     |
| Same content hash as latest event → `Unchanged`  | Always append             | Idempotent re-record                        |
| Conflict default `keep_both`                     | `reject`, `supersede`     | Never discards produced work (see OQ1)      |

## 4. File Structure

```text
baoclaw-core/src/fs_atomic.rs                 write_atomic, replace_symlink_atomic
baoclaw-core/src/engine/catalog/deliverable.rs  record_deliverable, reconcile_pointers
baoclaw-core/src/engine/catalog/naming.rs       update_pointer delegates to fs_atomic
baoclaw-core/src/engine/team/executor.rs        capture base version, handle outcomes
```

## 5. Required Ordering and Failure Modes

Order: (1) atomic versioned-file write, (2) conditional compare append (`append_if`), (3) atomic pointer swap, (4) emit
`TeamEvent::ArtifactConflict` when applicable.

| Failure                        | Behavior                                                                      | Test                |
| ------------------------------ | ----------------------------------------------------------------------------- | ------------------- |
| Crash after step 1             | Orphan versioned file; next `reconcile_pointers` garbage-collects it          | Crash-point test    |
| Crash after step 2             | Event exists, pointer stale; `reconcile_pointers` repairs it                  | Crash-point test    |
| Crash during step 3            | `rename` is atomic; old or new target, never missing                          | Reader-loop test    |
| Version conflict               | Content persisted as versioned file, pointer not advanced, outcome `Conflict` | Racing-writers test |
| Pointer fs without symlinks    | Copy fallback via `atomic-write-file`                                         | Fallback test       |
| Re-record of identical content | `Unchanged`, no event                                                         | Idempotency test    |
| Persist error                  | Surfaced as a `TeamEvent` error, not only `eprintln!`                         | Error-path test     |

## 6. Implementation Tasks

- [x] **6.0 Characterization and red tests.** Pin current pointer and persistence behavior; add `#[ignore]`d
      reproductions for G5 (missing-pointer window) and G6 (partial read).
- [x] **6.1 Dependencies.** `atomic-write-file` is already added in plan 04; confirm the `ATTRIBUTION.md` row.
- [x] **6.2 `fs_atomic`.** `write_atomic` and `replace_symlink_atomic` (temp symlink in the same directory, then
      `rename`). Validate paths against traversal before use.
- [x] **6.3 Compare Preconditions.** Add `Compare{stream, expected_version}` and `append_if` to the event store (additive).
- [x] **6.4 Record path.** `record_deliverable` runs the required ordering; returns
      `Recorded | Unchanged | Conflict{kept_as}`.
- [x] **6.5 Executor.** Agents capture the base version at start and pass it on persist; surface errors as events.
- [x] **6.6 Policy.** `catalog.conflict_policy = reject | keep_both | supersede`; default `keep_both`.
- [x] **6.7 Reconcile.** Idempotent `reconcile_pointers` (repair pointers from the DB, GC orphan versioned files) run
      at daemon start.
- [x] **6.8 Docs.** `docs/TEAMS.md`, `docs/INTERNALS.md`, zh-CN mirror, docs README index.

## 7. Acceptance Criteria

1. **Given** 8 writers racing on one deliverable with the same base version, **when** they persist, **then**
   exactly one returns `Recorded` and seven return `Conflict` with their content preserved.
2. **Given** a reader looping 5k iterations during pointer updates, **when** it resolves the pointer, **then** the
   target always exists and is complete.
3. **Given** two `CatalogStore` instances on the same database, **when** they race, **then** the outcome matches
   criterion 1.
4. **Given** a crash injected after each of steps 1–3, **when** `reconcile_pointers` runs, **then** the pointer
   matches the latest event and no orphan remains.
5. **Given** identical content recorded twice, **when** the second call runs, **then** the stream gains no event.
6. **Given** a persist failure, **when** it occurs, **then** a `TeamEvent` error is emitted.

## 8. Test Plan

- Unit: path validation, `Unchanged` detection, policy matrix.
- Concurrency: racing writers and reader loop (bounded iterations, no sleeps).
- Crash: failpoints between ordering steps; reopen and reconcile.
- Hermetic tempdirs only.

## 9. Rollout and Rollback

- Rollout: new behavior replaces the direct write; `reconcile_pointers` repairs pre-existing pointers on first start.
- Rollback: revert the binary; pointers remain valid symlinks and versioned files remain readable.

## 10. Risks

| Risk                                                 | Mitigation                                         |
| ---------------------------------------------------- | -------------------------------------------------- |
| `keep_both` grows disk usage                         | Orphan GC; document retention                      |
| Base version captured too late                       | Capture at agent start (task 6.5)                  |
| Filesystem lacks `rename` atomicity (network mounts) | Document unsupported; copy fallback is best effort |

## 11. Observability

Counters: recorded, unchanged, conflicts by policy, reconciled pointers, GC'd orphans. `TeamEvent::ArtifactConflict`
carries stream, expected and actual version.

## 12. Open Questions

- OQ1: Confirm default `catalog.conflict_policy = keep_both` (alternative: `reject`).

## 13. Implementation Log with Deviations

| Date       | Task  | Done | Deviation   | Rationale                                                                                                                                                                                                                                        | Follow-up |
| ---------- | ----- | ---- | ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------- |
| 2026-10-04 | 6.0   | Yes  | None        | Characterization tests in `deliverable_concurrency_tests.rs`                                                                                                                                                                                     | None      |
| 2026-10-04 | 6.1   | Yes  | None        | Confirmed `atomic-write-file` in Cargo.toml and ATTRIBUTION.md                                                                                                                                                                                   | None      |
| 2026-10-04 | 6.2   | Yes  | None        | Implemented `baoclaw-core/src/fs_atomic.rs` with `write_atomic` and `replace_symlink_atomic`                                                                                                                                                     | None      |
| 2026-10-04 | 6.3   | Yes  | None        | Added `Compare`, `deliverable_version_recorded`, `append_if`, `stream_version`                                                                                                                                                                   | None      |
| 2026-10-04 | 6.4   | Yes  | None        | Implemented `engine/catalog/deliverable.rs` with 4-step ordering and outcome types                                                                                                                                                               | None      |
| 2026-10-04 | 6.5   | Yes  | None        | Captured base_version in executor, emitted `TeamEvent::Error` and `TeamEvent::ArtifactConflict`                                                                                                                                                  | None      |
| 2026-10-04 | 6.6   | Yes  | None        | Added `CatalogConfig` with `conflict_policy` defaulting to `keep_both`                                                                                                                                                                           | None      |
| 2026-10-04 | 6.7   | Yes  | None        | Implemented `reconcile_pointers`, wired into daemon startup                                                                                                                                                                                      | None      |
| 2026-10-04 | 6.8   | Yes  | None        | Updated `docs/TEAMS.md`, `docs/INTERNALS.md`, `docs/README.zh-CN.md`                                                                                                                                                                             | None      |
| 2026-10-04 | Audit | Yes  | Fix/Enhance | Connected `conflict_policy` from `CatalogConfig` to `HeadlessEngineKit`/`TeamExecutor`; protected non-symlink pointers & GC'd stale `.tmp_symlink_*` in `reconcile_pointers`; added unit tests for `Reject`, `Supersede`, and pointer protection | None      |

## 14. Definition of Done

- All tasks checked; criteria 1–6 verified with command output.
- Docs and zh-CN mirror updated; deviations recorded.

## See also

- [00 Overview and ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md)
- [Plan 04: Event-Sourced Catalog](2026-10-04-freshness-evolution-04-event-sourced-catalog.md)
- [Plan 1: Unified Catalog Core & Provenance Engine](2026-09-12-unified-catalog-core-and-provenance.md)
- [Catalog Plans Index](INDEX.md)

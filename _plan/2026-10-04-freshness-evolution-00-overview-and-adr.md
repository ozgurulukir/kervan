# Freshness Evolution 00: Overview and ADR

> **Scope**: Shared decisions for plans 04–08 (event-sourced catalog, reactive freshness, conflict-safe deliverables,
> resumable event watches, causality and time-travel), following catalog plans 1–3. This file is the single source
> of truth (SSOT) for the defect table, library choices, stream taxonomy, event schema and execution order.
> Plans 04–08 link here instead of repeating it.
> **Target Date**: 2026-10-04
> **Status**: Completed

## 1. Executive Summary

The catalog (`baoclaw-core/src/engine/catalog/`) stores entries in a mutable `catalog.jsonl` snapshot and answers
freshness questions by re-reading files on every call. Nine verified defects (section 2) cause lost writes after a
crash, silent data loss across processes, non-atomic deliverable writes, and a lossy event channel.

Following catalog plans 1, 2, and 3, this initiative (plans 04 through 08) replaces the snapshot with an append-only
event log in SQLite, derives every view (catalog, freshness verdicts, causality graph) from that log, and adds
conditional compare preconditions and resumable event watches. The `CatalogStore` public API stays source-compatible
throughout.

Following strict clean-room open-source engineering principles, the architecture synthesizes established patterns
from permissive OSS projects (Apache-2.0 / MIT):

1. **Incremental Recomputation & Early Cutoff**: Derived from **Salsa** (`salsa-rs`, Apache-2.0 / MIT) — Red-Green
   status tracking, query memoization, and early cutoff to halt cascading invalidations when content hashes do not change.
2. **MVCC & Conditional Transactions**: Derived from **etcd** (Apache-2.0) — Monotonic revision numbering,
   atomic `Txn` conditional compares (`Compare`), and resilient watch resumption from a target revision.
3. **Optimistic Stream Appends & High-Water Mark Cursors**: Derived from **NATS JetStream** (Apache-2.0) and
   **Marten** (MIT) — Subject/stream-scoped sequence checks and gap-free projection progression up to a committed
   high-water mark.
4. **Lineage & Provenance Modeling**: Derived from **OpenLineage** and **W3C PROV** (Apache-2.0) — Directed acyclic
   graphs linking artifact deliverables to upstream execution runs via `wasDerivedFrom` semantics.

## 2. Verified Defects (SSOT)

Line numbers are from commit `8f513e1`. Every defect gets a red `#[ignore]`d reproduction test in plan 04 task 4.0
and the matching fix lands in the plan named in the last column.

| ID  | Location                                     | Defect                                                                                                                                                                                                  | Fixed in |
| --- | -------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------- |
| G1  | `store.rs:514-543` `append_entry_to_disk`    | `flush()` without `sync_data`; an acknowledged insert can vanish on power loss                                                                                                                          | 04       |
| G2  | `store.rs:97-127` `load_from_disk`           | Unparsable lines are skipped silently; a torn last line makes the next append concatenate onto it                                                                                                       | 04       |
| G3  | `store.rs:546-583` `compact`                 | Rebuilds from one process's memory and renames over the file; concurrent appends from `bao-team` (`bao-team.rs:1222,1355,1412,1577`) are lost; fixed `.tmp` path lets two compactors clobber each other | 04       |
| G4  | `store.rs:546-583` `compact`                 | Neither the temp file nor the parent directory is fsynced                                                                                                                                               | 04       |
| G5  | `naming.rs:178-212` `update_pointer`         | `remove_file` then `symlink` leaves a window with no pointer; copy fallback is not atomic                                                                                                               | 06       |
| G6  | `executor.rs` `maybe_persist_agent_artifact` | `tokio::fs::write` is neither atomic nor durable; readers see partial files (false `ContentMismatch`); errors only `eprintln!`                                                                          | 06       |
| G7  | `store.rs:298-362` `invalidate_recursive`    | `contains(dep)` matches an empty string and URN prefixes; O(N·depth) scan under the write lock; dirty flags stay in memory; cascade is not atomic                                                       | 04, 05   |
| G8  | `store.rs:63,80` `broadcast::channel(128)`   | Lossy; consumers silently miss events after `Lagged`                                                                                                                                                    | 07       |
| G9  | `store.rs:~374,388` freshness checks         | `FreshnessEngine::new()` per call makes the git-diff memoization useless                                                                                                                                | 05       |

## 3. Architecture Decision Record

### 3.1 Context

Freshness is a correctness feature: a false "fresh" verdict makes an agent skip work on stale input; a false "stale"
verdict only costs tokens. The store must therefore be durable, multi-process safe, and explainable. The repo already
carries `rusqlite` 0.31 (bundled) with a documented WAL pattern in `engine/cross_session_db.rs`.

### 3.2 Decision

1. **Storage**: one SQLite database `.baoclaw/catalog-events.db` (WAL, `synchronous=FULL`, `busy_timeout=5000`,
   `foreign_keys=ON`) accessed through `spawn_blocking` and a `Mutex<Connection>`. SQLite provides atomic
   transactions, cross-process locking, crash recovery and `PRAGMA data_version` change detection. A hand-written WAL
   file would re-implement all four.
2. **State is a fold of events**. In-memory maps in `CatalogStore` are a projection; order is durable append first,
   then memory apply.
3. **`catalog.jsonl` becomes a derived export**, written with `atomic-write-file` and debounced. `bao-team` offline
   fallbacks read the export until plan 04 task 4.7 moves them to the database.
4. **Libraries over hand-written code** for graph, watcher, glob and atomic file writes (section 4).
5. **Stable identity**: artifact URNs change per commit (`resource_id` embeds commit, branch and agent). The stable
   identity of a logical deliverable is its declared `output_file` pointer path (plan 06).
6. **Schema versioning** uses `PRAGMA user_version`, not a migration crate.
7. **Locks**: `tokio::sync::RwLock` only; never held across `.await` on disk I/O (AGENTS.md concurrency rule).

### 3.3 Permissive Open-Source Design Foundations

| Pattern                                 | Permissive Reference                      | Application in BaoClaw                                                                                                                          |
| --------------------------------------- | ----------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| Red-Green Recomputation & Early Cutoff  | Salsa (`salsa-rs`, Apache-2.0 / MIT)      | Plan 05: Tentatively mark dependents Red on source edits; if recomputed hash is identical, mark Green and halt downstream invalidation cascade. |
| Compare Transactions & Watch Resumption | etcd (Apache-2.0)                         | Plans 04, 06, 07: Atomic compare preconditions (`append_if`) and watch streams resuming from `start_seq`.                                       |
| Stream Sequence & High-Water Mark       | NATS JetStream (Apache-2.0), Marten (MIT) | Plans 04, 07: Per-stream versions, global monotonic sequence (`seq`), and async projection high-water marks.                                    |
| Provenance Lineage DAG                  | OpenLineage & W3C PROV (Apache-2.0)       | Plan 08: Causality graph linking artifact deliverables to upstream tasks and input revisions.                                                   |

### 3.4 Consequences

- Plus: crash-safe writes, cross-process correctness, gap-free subscriptions, replayable history.
- Minus: two new files per project (`catalog-events.db`, `-wal`, `-shm`) and a one-time import from `catalog.jsonl`.
- `DagScheduler` (`engine/team/scheduler.rs`) keeps its hand-rolled topological sort. Moving it onto `petgraph` is a
  recorded non-goal and follow-up.
- Event-store logic is a new module, `engine/catalog/events/`, so `store.rs` shrinks rather than grows.

### 3.5 Rejected Alternatives

| Alternative                      | Reason rejected                                               |
| -------------------------------- | ------------------------------------------------------------- |
| Hand-rolled WAL file plus CRC    | Re-implements transactions and locking; needs `fs4`/`fd-lock` |
| `redb` / `sled`                  | New dependency without repo precedent; SQLite already present |
| `arc-swap`, `im` for projections | YAGNI; no measured lock contention                            |
| `crc32fast`                      | SQLite already guarantees page integrity                      |
| `rusqlite_migration`             | `user_version` is sufficient for a single table family        |
| `notify` 9.x                     | Release candidates only; pin stable 8.2                       |

## 4. Library Table

All versions verified with `cargo info`. Each new crate needs an `ATTRIBUTION.md` row in the plan that adds it.

| Crate                   | Version         | Licence        | Plan   | Used for                                                             |
| ----------------------- | --------------- | -------------- | ------ | -------------------------------------------------------------------- |
| `rusqlite`              | 0.31 (existing) | MIT            | 04     | Event store; do not upgrade                                          |
| `atomic-write-file`     | 0.3.1           | BSD-3          | 04, 06 | Snapshot export, deliverables, copy fallback                         |
| `petgraph`              | 0.8.3           | MIT/Apache-2.0 | 05, 08 | `StableDiGraph`, `Dfs`+`Reversed`, `toposort`, `has_path_connecting` |
| `notify`                | 8.2.0           | CC0            | 05     | File watching                                                        |
| `notify-debouncer-full` | 0.5.0           | MIT/Apache-2.0 | 05     | Debounce (0.8 is rc)                                                 |
| `globset`               | 0.4             | Unlicense/MIT  | 05     | Compiled scope matching (already transitive via `ignore`)            |
| `tokio-util` (`time`)   | 0.7             | MIT            | 05     | `DelayQueue` for TTL expiry                                          |

## 5. Stream Taxonomy and Event Schema (SSOT)

### 5.1 Streams

| Stream id                                       | Content                             | Owner plan |
| ----------------------------------------------- | ----------------------------------- | ---------- |
| `entry/<urn>`                                   | Lifecycle of one catalog entry      | 04         |
| `deliverable/<project_slug>/<pointer_rel_path>` | Versions of one logical deliverable | 06         |

Stream ids are validated (non-empty, no NUL, ≤512 bytes, no `..` segment) before use.

### 5.2 Table

```sql
CREATE TABLE events (
  seq            INTEGER PRIMARY KEY AUTOINCREMENT,
  stream_id      TEXT    NOT NULL,
  version        INTEGER NOT NULL,
  event_type     TEXT    NOT NULL,
  schema_ver     INTEGER NOT NULL,
  payload        TEXT    NOT NULL CHECK (json_valid(payload)),
  causation_id   TEXT,
  correlation_id TEXT,
  recorded_at    TEXT    NOT NULL,
  UNIQUE (stream_id, version)
);
CREATE INDEX idx_events_stream ON events (stream_id, version);
```

`AUTOINCREMENT` guarantees positions are monotonic and never reused, which checkpoints (plan 07) rely on.

### 5.3 Event types

| Type                         | Payload                                                      |
| ---------------------------- | ------------------------------------------------------------ |
| `EntryRecorded`              | `entry`, `inputs: Vec<InputRef{urn, version, content_hash}>` |
| `EntryRemoved`               | `reason`                                                     |
| `EntryInvalidated`           | `cause`, `upstream` (urn)                                    |
| `EntryRevalidated`           | `verdict_basis`                                              |
| `DeliverableVersionRecorded` | `urn`, `versioned_path`, `content_hash` (plan 06)            |

Source-file churn is **not** persisted; only entry-level events are, to keep volume low.

### 5.4 Append contract

`append(stream, Precondition, events)` is one `BEGIN IMMEDIATE` transaction. `Precondition` is
`Unconditional | Absent | Present | AtVersion(n)`. A mismatch returns `PreconditionFailed{stream, expected, actual}`.
The `UNIQUE (stream_id, version)` index is the backstop under any race.

## 6. Execution Order and Dependencies

| Order | Plan                             | Depends on       | Blocks         |
| ----- | -------------------------------- | ---------------- | -------------- |
| 1     | 04 Event-sourced catalog         | none             | 05, 06, 07, 08 |
| 2     | 06 Conflict-safe deliverables    | 04               | none           |
| 3     | 07 Resumable event watch         | 04               | 05             |
| 4     | 05 Reactive freshness projection | 04, 07           | 08 (optional)  |
| 5     | 08 Causality and time-travel     | 04 (05 optional) | none           |

The execution order above is the recommended merge order.

## 7. Shared Policies

- **Rollout**: each plan ships behind its own commit series with docs in the same commit. No plan changes the
  `CatalogStore` public signature without a compatibility shim.
- **Rollback**: plan 04 keeps `catalog.jsonl` exported, so reverting the binary leaves a readable snapshot.
- **Testing**: hermetic tempdirs through the `_in` / `with_` seams, never `~/.baoclaw`; test modules at the end of
  each file; a regression test accompanies every defect fix.
- **Docs**: update `docs/INTERNALS.md`, `docs/TEAMS.md`, the `docs/README.zh-CN.md` mirror and the docs README index
  in the same commit as the behavior change.
- **Implementation log**: every plan carries a deviations table. Record a deviation the moment it happens.

## 8. Implementation Log with Deviations

| Date       | Task                     | Done | Deviation | Rationale | Follow-up                    |
| ---------- | ------------------------ | ---- | --------- | --------- | ---------------------------- |
| 2026-10-04 | Overview and ADR written | Yes  | None      | n/a       | Review before plan 04 starts |

## 13. Planned vs As-Built Symbol Reconciliation

| Planned Symbol | As-Built Symbol / File      | Status     | Notes                                                                             |
| -------------- | --------------------------- | ---------- | --------------------------------------------------------------------------------- |
| `Reversed`     | `petgraph::visit::Reversed` | `ARTIFACT` | Third-party graph adapter from `petgraph` crate; not a repository-internal symbol |

## See also

- [Plan 1: Unified Catalog Core & Provenance Engine](2026-09-12-unified-catalog-core-and-provenance.md)
- [Plan 2: Staleness Detection & Freshness Engine](2026-09-12-staleness-detection-and-freshness-engine.md)
- [Plan 3: Ecosystem Catalog Layers & Cockpit Tooling](2026-09-12-ecosystem-catalog-layers-and-tooling.md)
- [Plan 04: Event-Sourced Catalog](2026-10-04-freshness-evolution-04-event-sourced-catalog.md)
- [Plan 05: Reactive Freshness Projection](2026-10-04-freshness-evolution-05-reactive-freshness-projection.md)
- [Plan 06: Optimistic Concurrency and Atomic Deliverables](2026-10-04-freshness-evolution-06-optimistic-concurrency-and-atomic-deliverables.md)
- [Plan 07: Resumable Event Watch](2026-10-04-freshness-evolution-07-resumable-event-watch.md)
- [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md)
- [Catalog Plans Index](INDEX.md)

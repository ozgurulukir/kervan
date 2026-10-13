# Plan 7: Resumable Event Watch

> **Scope**: Gap-free, ordered, resumable delivery of catalog events to the daemon, gateways, TUI and CLI, inspired by
> etcd Watch and NATS JetStream consumer cursors.
> **Target Date**: 2026-10-04
> **Status**: Implemented
> **Depends on**: [00](2026-10-04-freshness-evolution-00-overview-and-adr.md), 04
> **Blocks**: 05

## 1. Executive Summary

Fixes G8. The lossy in-memory `broadcast::channel(128)` becomes an ephemeral notification hint; the SQLite event log
is the authoritative source of truth.

Adopting the watch cursor pattern from **etcd** (Apache-2.0, `Watch` from `start_revision`) and **NATS JetStream**
(Apache-2.0, durable consumer ack floor):

1. A watcher attaches with an optional `start_seq`.
2. It replays historical committed events from the database up to the committed high-water mark, transitions seamlessly
   to live notifications without dropping or reordering events, and falls back to a database range read whenever channel
   lag occurs.
3. Plan 05 consumes this watch as its sole tailing mechanism.

Audit result: only `store.rs` and `mod.rs` reference `CatalogEvent`, so no external subscriber needs migration.

## 2. Goals and Non-goals

### Goals

- No missed and no reordered events, including across gateway restarts and daemon reconnections.
- A slow consumer never blocks concurrent database writers.
- Cross-process events reach the daemon (CLI writes in `bao-team` are visible to the background daemon).

### Non-goals

- Exactly-once delivery (the contract is at-least-once, ordered by monotonic `seq`; consumers dedup by sequence).
- Telegram push notifications (a later consumer of this underlying API).

## 3. Design Decisions

| Decision                                                                                     | Alternative rejected    | Why                                                    |
| -------------------------------------------------------------------------------------------- | ----------------------- | ------------------------------------------------------ |
| Buffer live events first, replay log to head, drain buffer, dedup by `seq`                   | Replay then subscribe   | Closes the race window where events arrive mid-attach  |
| On channel `Lagged`, re-read from the DB at the last acknowledged `seq`                      | Drop events silently    | Eliminates G8 data loss                                |
| Poll `PRAGMA data_version` every ~250 ms for cross-process writes                            | File watcher on the DB  | Cheap, portable, no extra inotify handles              |
| Bounded per-subscriber `mpsc` (256); overflow flips to pull mode, disconnect after `max_lag` | Unbounded queue         | Writers never block; daemon memory remains bounded     |
| Client-held position by default; optional named checkpoints                                  | Server-only checkpoints | Stateless clients stay simple; Telegram restarts often |

## 4. File Structure

```text
baoclaw-core/src/engine/catalog/events/subscribe.rs   read_all, watch, handoff, checkpoints
baoclaw-core/src/ipc/router.rs                         catalogWatch, catalogCheckpoint
baoclaw-core/src/shared_client/catalog.rs              client watch API
ts-ipc/protocol.ts (+ protocol.test.ts)                catalog/event notification, methods
ts-ipc/gateway/                                        CatalogWatch cursor helper
baoclaw-core/src/bin/bao-team.rs                       catalog tail [--from N] [--follow]
```

## 5. Delivery Semantics and Failure Modes

Delivery is **at-least-once and ordered by `seq`**. Consumers dedup by `seq`.

| Failure                                 | Behavior                                                                                             | Test               |
| --------------------------------------- | ---------------------------------------------------------------------------------------------------- | ------------------ |
| Event committed during watch attachment | Buffered, delivered after historical replay, deduped                                                 | Handoff race test  |
| Broadcast channel `Lagged`              | Re-read from DB starting at last acknowledged `seq`                                                  | Forced-lag test    |
| Slow consumer exceeds buffer            | Pull mode, then disconnect after `max_lag`                                                           | Slow-consumer test |
| Gateway restart                         | Resumes from its checkpoint or stored `seq`                                                          | Resume test        |
| Another process commits                 | Detected within ~250 ms via `data_version` polling                                                   | Two-process test   |
| Position requested beyond head          | Actionable error: "Cannot watch from position N because the log ends at M. To fix, re-watch from M." | Bounds test        |

## 6. Implementation Tasks

- [x] **7.0 Audit and characterization.** Grep every `CatalogEvent` consumer; pin current broadcast behavior; add an
      `#[ignore]`d red test for G8 (lag drops events).
- [x] **7.1 Read API.** `read_all(from_exclusive, limit)` with a filter (stream prefix, event types).
- [x] **7.2 Watch cursor.** Seamless handoff algorithm, bounded `mpsc`, pull-mode fallback, `max_lag` disconnect.
- [x] **7.3 Cross-process tail.** `data_version` poller feeding the same notification path.
- [x] **7.4 Checkpoints.** `consumer_checkpoints(consumer PRIMARY KEY, seq, updated_at)`; set/get in one
      transaction; `user_version` bump with migration.
- [x] **7.5 IPC.** `catalogWatch{from_seq?, filter?}`, `catalog/event` notifications carrying `seq`,
      `catalogCheckpoint`. Update router, `shared_client/catalog.rs`, `ts-ipc/protocol.ts` and `protocol.test.ts`.
- [x] **7.6 Gateway SDK.** TS `CatalogWatch` with automatic resumption from the last acknowledged sequence.
- [x] **7.7 CLI.** `bao-team catalog tail [--from N] [--follow]` as the reference consumer.
- [x] **7.8 Docs.** `docs/INTERNALS.md`, zh-CN mirror, docs README index.

## 7. Acceptance Criteria

1. **Given** a writer committing 10k events while a watcher attaches, **when** the watcher drains, **then** it
   receives every sequence number exactly once in order (after dedup) with no gap.
2. **Given** a watcher stalled until the channel lags, **when** it resumes, **then** it receives all missed
   events from the database without gap.
3. **Given** a consumer checkpoint at N, **when** the gateway restarts, **then** delivery resumes at N+1.
4. **Given** another process appending, **when** the daemon is watching, **then** events arrive within 1 s.
5. **Given** a stalled watcher, **when** writers append, **then** writer latency is unaffected (p99 within 2× of
   baseline).
6. IPC schema tests in `protocol.test.ts` and Rust router tests pass; `npm run typecheck` and `npm run test` pass.

## 8. Test Plan

- Unit: handoff ordering with injected interleavings; dedup; filter matrix.
- Property: any interleaving of appends and watch attachments yields a contiguous delivered sequence.
- Integration: two-process tail; gateway resume.
- Hermetic tempdirs; no fixed sleeps (poll with a deadline).

## 9. Rollout and Rollback

- Rollout: additive IPC methods; old clients ignore the new notification.
- Rollback: revert the binary; the checkpoint table stays unused.

## 10. Risks

| Risk                                  | Mitigation                                             |
| ------------------------------------- | ------------------------------------------------------ |
| `data_version` polling cost           | 250 ms interval; one poller per database               |
| Duplicate delivery confuses consumers | Sequence number on every event; documented contract    |
| IPC schema drift between Rust and TS  | Protocol tests on both sides; gateway SDK parity check |

## 11. Observability

Gauges: watcher count, max lag. Counters: pull-mode flips, disconnects, lag re-reads, checkpoint writes.

## 12. Open Questions

- OQ1: `max_lag` default (proposal: 10k events).

## 13. Implementation Log with Deviations

| Date       | Task                        | Done | Deviation | Rationale                                                                                                                      | Follow-up |
| ---------- | --------------------------- | ---- | --------- | ------------------------------------------------------------------------------------------------------------------------------ | --------- |
| 2026-10-05 | 7.0 Audit & Red Tests       | Yes  | None      | Characterized subscriber baseline in `tests/catalog_watch_tests.rs`                                                            | None      |
| 2026-10-05 | 7.1 Filtered Read API       | Yes  | None      | Added `WatchFilter` and `read_all_filtered` / `read_all_filtered_async` with indexed SQLite query                              | None      |
| 2026-10-05 | 7.2 Watch Cursor Engine     | Yes  | None      | Implemented `EventWatcher` in `subscribe.rs` with buffer-first subscribe, history replay, and WAL fallback on `Lagged`         | None      |
| 2026-10-05 | 7.3 Cross-Process Tail      | Yes  | None      | Synchronous version snapshot before async spawn in `spawn_data_version_poller`; wakes local watchers on external SQLite writes | None      |
| 2026-10-05 | 7.4 Checkpoints & Migration | Yes  | None      | Schema v2 migration added `consumer_checkpoints` table; added atomic `set_checkpoint` (UPSERT) and `get_checkpoint`            | None      |
| 2026-10-05 | 7.5 IPC Surface             | Yes  | None      | Added `catalogWatch` and `catalogCheckpoint` to `router.rs`, `shared_client/catalog.rs`, `events.rs`, `ts-ipc/protocol`        | None      |
| 2026-10-05 | 7.6 Gateway SDK             | Yes  | None      | Implemented `CatalogWatch` helper in `ts-ipc/gateway/catalogWatch.ts` with auto-resumption from checkpoints                    | None      |
| 2026-10-05 | 7.7 CLI Reference Consumer  | Yes  | None      | Added `bao-team catalog tail [--from N] [--follow] [--limit L]` with live daemon streaming & offline SQLite WAL fallback       | None      |
| 2026-10-05 | 7.8 Documentation           | Yes  | None      | Updated `docs/INTERNALS.md`, `docs/README.zh-CN.md`, and plan log                                                              | None      |

## 14. Definition of Done

- All tasks checked; criteria 1–6 verified with command output.
- Rust and TS protocol parity verified; docs updated; deviations recorded.

## See also

- [00 Overview and ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md)
- [Plan 04: Event-Sourced Catalog](2026-10-04-freshness-evolution-04-event-sourced-catalog.md)
- [Plan 05: Reactive Freshness Projection](2026-10-04-freshness-evolution-05-reactive-freshness-projection.md)
- [Catalog Plans Index](INDEX.md)

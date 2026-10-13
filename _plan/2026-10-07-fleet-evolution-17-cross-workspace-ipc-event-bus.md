# Plan 17: Live Daemon Internal Cross-Workspace Event Bus & IPC Broadcast

> **Scope**: Implement an in-memory publish-subscribe event bus inside the single running `baoclaw-core` daemon, interconnecting active project cartridge sessions, Home Base, and connected IPC clients (`baoclaw.sock`). Broadcasts deliverable invalidations, updates, and freshness signals in real time without polling disk or SQLite databases.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 16 (Federated Catalog & Cross-Project URNs), Plan 07 (Resumable Event Watch)  
> **Blocks**: Plan 19 (Episodic Staleness Cases), Plan 21 (Fleet Hybrid Search)

---

## 1. Executive Summary

In Plan 16, BaoClaw established the `FederatedCatalog`, enabling cross-project deliverable resolution and causality tracking across registered workspaces. However, cross-project freshness currently relies on on-demand checks (`check_freshness`, `locate_catalog_db`) against foreign SQLite databases opened in `SQLITE_OPEN_READ_ONLY`.

In our central daemon architecture, **a single `baoclaw-core` daemon** (`$XDG_RUNTIME_DIR/baoclaw.sock`) owns the runtime session, hosting both the Root Anchor context (Home Base) and multiple project cartridge sessions (`{cwd_hash}-main`).

When multiple project sessions or background teams are active simultaneously:

1. **No Real-Time Push Notification**: If Project A (`/src/shared-sdk`) updates or invalidates an artifact (`urn:baoclaw:artifact:shared-sdk:types.d.ts`), Project B (`/src/web-client`) or Home Base only discovers the invalidation when an agent manually polls or runs `check_freshness`.
2. **Disconnected Client Surfaces**: External clients (TUI cockpit, Web Gateway, Telegram) connected to the daemon socket do not receive streaming notifications when deliverables change across the fleet.
3. **Redundant Replays**: Cartridge stores must execute `PRAGMA data_version` checks or reload SQLite tables to detect upstream changes.

_(Note: Multi-host inter-daemon networking across different physical machines or servers is preserved as a future Phase 5 milestone in [Plan 23](2026-10-07-fleet-evolution-23-multi-host-distributed-core-mesh.md).)_

This plan introduces the **Single-Daemon Internal Cross-Workspace Event Bus**:

- **In-Memory Fleet Event Hub**: A centralized, non-blocking `tokio::sync::broadcast` channel embedded directly in the daemon's `SharedState`.
- **Instant Cross-Cartridge Signaling**: When any `CatalogStore` commits an event (`CatalogEvent::EntryInvalidated`, `EntryUpdated`, `EntryRegistered`), it publishes to the internal fleet bus with zero socket overhead.
- **Selective Memory Invalidation**: Active project cartridge sessions and Home Base listen to the internal bus and mark local freshness projections and cached dependency trees as dirty in memory, strictly preserving the zero-disk-mutation invariant for foreign workspaces.
- **Client IPC Event Streaming**: External surfaces connected to `baoclaw.sock` can subscribe via JSON-RPC (`catalogSubscribe`) to receive real-time streaming notifications.

---

## 2. Goals and Non-goals

### Goals

1. **Sub-Millisecond In-Memory Invalidation**: Propagate deliverable invalidation events across all active sessions in the daemon with sub-millisecond latency.
2. **Strict Invariant Adherence**:
   - Adhere to the single-daemon invariant: exactly one daemon socket at `$XDG_RUNTIME_DIR/baoclaw.sock`.
   - Preserve the single-writer invariant: receiving sessions mark local memory projections as dirty; never write to foreign workspace databases.
3. **Streaming Client Notifications**: Expose a clean JSON-RPC subscription API (`catalogSubscribe` / `catalog.event`) over the existing daemon IPC socket for TUI, Web Gateway, and CLI.
4. **Selective Topic / URN Filtering**: Subscribers can filter events by project ID, category, or URN prefix to minimize unnecessary context recomputation.

### Non-goals

1. **Multi-Host Clustering**: Inter-daemon networking across different host machines is deferred to Plan 23.
2. **Multiple Local Daemons**: Running multiple concurrent daemons on the same local host is an anti-pattern and strictly unsupported.
3. **Replacing SQLite Persistence**: The event bus transports ephemeral event notifications in memory; durable historical event sourcing remains in `catalog-events.db`.

---

## 3. Touch Surface & Semantic Grouping

The implementation spans three primary semantic surfaces within `baoclaw-core`:

### A. In-Memory Event Hub (`baoclaw-core/src/engine/catalog/event_bus.rs`)

- `FleetEventBus`: Wraps `tokio::sync::broadcast::Sender<CatalogEventEnvelope>` with capacity tuning, overflow handling, and topic-based filtering.
- `CatalogEventEnvelope`: Contains `seq`, `timestamp`, `source_project`, `event`, and affected `urn`.
- Embed `FleetEventBus` in `SharedState` (`baoclaw-core/src/main.rs`).

### B. Catalog & Federation Integration (`baoclaw-core/src/engine/catalog/federation/`)

- Wire `CatalogStore` mutation paths (`insert`, `remove`, `invalidate`) to publish to `FleetEventBus` when a bus handle is present.
- Wire `FederatedCatalog`: subscribe to `FleetEventBus` and invalidate cached deliverable entries and freshness statuses across all monitored workspaces.

### C. Daemon IPC Streaming & Surfaces (`baoclaw-core/src/ipc/` & `ts-ipc`)

- `router.rs`: Add `catalogSubscribe` and `catalogUnsubscribe` methods.
- `shared_client/catalog.rs`: Handle subscription lifecycle, forwarding matching broadcast events to the client's `WriterRef` as `catalog.event` JSON-RPC notifications.
- `ts-ipc/protocol/methods.ts`: Add `catalogSubscribe` and `catalog.event` types.
- `docs/INTERNALS.md`: Update architecture documentation with internal fleet event bus details.

---

## 4. Architecture & Data Flow

```text
┌─────────────────────────────────────────────────────────────────────────────┐
│                    Single baoclaw-core Daemon Process                       │
│                                                                             │
│  ┌─────────────────────────┐               ┌─────────────────────────────┐  │
│  │ Cartridge A (shared-sdk)│               │  Cartridge B (web-client)   │  │
│  │                         │               │                             │  │
│  │ [CatalogStore A]        │               │  [Freshness Projection]     │  │
│  │       │                 │               │             ▲               │  │
│  │       ▼ (Artifact edit) │               │             │ (Mark dirty)  │  │
│  │ [Local Event DB]        │               │  [FederatedCatalog Listener]│  │
│  │       │                 │               │             ▲               │  │
│  └───────┼─────────────────┘               └─────────────┼───────────────┘  │
│          │                                               │                  │
│          ▼                                               │                  │
│     ┌─────────────────────────────────────────────────────────┐             │
│     │   SharedState FleetEventBus (tokio::sync::broadcast)    │             │
│     └────────────────────────────┬────────────────────────────┘             │
│                                  │                                          │
│                                  ▼                                          │
│                     ┌─────────────────────────┐                             │
│                     │  IPC Client Broadcaster │                             │
│                     └────────────┬────────────┘                             │
└──────────────────────────────────┼──────────────────────────────────────────┘
                                   │
                   Single baoclaw.sock UDS Connection
                                   │
                                   ▼
              ┌──────────────────────────────────────────┐
              │ Connected Clients:                       │
              │ - TUI Cockpit (Live Status Indicator)    │
              │ - Web Gateway (Animated DAG Graph)       │
              │ - Telegram / CLI Surfaces                │
              └──────────────────────────────────────────┘
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Core Fleet Event Hub

- [x] Create `baoclaw-core/src/engine/catalog/event_bus.rs` with `FleetEventBus` and `CatalogEventEnvelope`.
- [x] Add `fleet_event_bus: Arc<FleetEventBus>` to `SharedState`.
- [x] Connect `CatalogStore` write methods to publish events to `FleetEventBus`.

### Phase 2: In-Memory Federation Reactive Invalidation

- [x] Connect `FederatedCatalog` to listen to `FleetEventBus`.
- [x] Invalidate in-memory cached entries and mark affected downstream dependencies dirty without disk writes.
- [x] Unit tests for cross-workspace in-memory invalidation propagation.

### Phase 3: Daemon IPC Streaming

- [x] Implement `catalogSubscribe` / `catalogUnsubscribe` in `router.rs` and `shared_client/catalog.rs`.
- [x] Send `catalog/fleetEvent` JSON-RPC streaming notifications to subscribed clients.
- [x] Update `ts-ipc` protocols with TypeScript interfaces.

### Phase 4: Integration Testing & Verification

- [x] Integration tests in `tests/fleet_event_bus_tests.rs`: mutate Project A deliverable, assert Project B freshness projection marks dirty within <5ms.
- [x] Verify zero-disk-write invariant for foreign projects.
- [x] Full validation: `cargo check`, `cargo clippy`, `cargo test`, `npm run typecheck`.

---

## 6. Acceptance Criteria

1. **Given** an active daemon session with Project A and Project B, **when** Project A invalidates a deliverable, **then** Project B's in-memory freshness projection reflects dirty status in under 5ms without polling SQLite.
2. **Given** a connected IPC client with active `catalogSubscribe`, **when** any deliverable in the fleet is updated, **then** the client receives a formatted `catalog/fleetEvent` notification over `baoclaw.sock`.
3. **Given** an invalidation in Project A, **when** Project B processes the event, **then** zero write operations occur on Project B's disk files.

---

## 7. Rollout and Rollback

- **Rollout**: Additive in-memory feature in `SharedState`. Existing single-project workflows remain completely unaffected.
- **Rollback**: If event bus causes broadcast lag or memory issues, consumers fall back to on-demand read-only polling (`locate_catalog_db`).

---

## 8. Implementation Log with Deviations

| Date       | Task                                       | Done | Deviation        | Rationale                                                                                                                                                                                             | Follow-up                           |
| ---------- | ------------------------------------------ | ---- | ---------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------- |
| 2026-10-07 | Plan Specification                         | Yes  | Scope refinement | Pivoted from multi-daemon socket mesh to single-daemon internal event bus per architecture doctrine; multi-host mesh deferred to Plan 23                                                              | Proceed to Phase 1 implementation   |
| 2026-10-07 | Fleet Event Bus Implementation             | Yes  | None             | Implemented `FleetEventBus`, `CatalogEventEnvelope`, `FleetEventFilter`, `catalogSubscribe`/`catalogUnsubscribe` SCM handlers, TS SDK parity (104 methods), and integration tests. All suites passed. | Plan 17 complete. Ready for Step 9. |
| 2026-10-07 | Review, Edge Case Hardening & Verification | Yes  | None             | Hardened streaming task termination on broken IPC pipe, verified all suites (1276 lib + 12 bin tests, TS workspaces), updated .gitignore for local catalog DBs.                                       | Ready for Step 9.                   |

---

## 9. Definition of Done

- In-memory `FleetEventBus` implemented with async Tokio broadcast.
- Zero-disk-mutation invariant maintained and tested.
- IPC streaming notifications verified for connected clients.
- Hermetic integration tests passing in CI.
- Updated `docs/INTERNALS.md`.

---

## See also

- [Plan 16: Cross-Project Asset & Dependency Tracking](2026-10-05-freshness-evolution-16-cross-project-asset-dependency-tracking.md)
- [Plan 07: Resumable Event Watch](2026-10-04-freshness-evolution-07-resumable-event-watch.md)
- [Plan 19: Episodic Memory Invalidation & Staleness Cases](2026-10-07-cognitive-memory-19-episodic-staleness-cases.md)
- [Plan 23: Multi-Host Distributed Core & Inter-Daemon Fleet Mesh](2026-10-07-fleet-evolution-23-multi-host-distributed-core-mesh.md)

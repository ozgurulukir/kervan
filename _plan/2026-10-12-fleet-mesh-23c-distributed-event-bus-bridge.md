# Plan 23C: Distributed Fleet Event Bus Bridge & Reactive State Federation

> **Scope**: Bridge the in-memory `FleetEventBus` across network boundaries connecting multiple sovereign `baoclaw-core` daemons over the secure mesh transport. Propagates catalog mutations, deliverable invalidations, and task lifecycle events in real time across hosts with anti-echo loop prevention, dynamic subscription filtering, and zero-disk-write isolation.  
> **Target Date**: 2026-10-15  
> **Status**: Completed  
> **Depends on**: Plan 17 (Fleet Event Bus), Plan 23A (Mesh Transport), Plan 23B (LAN Discovery)  
> **Blocks**: Plan 23D (Remote Team Dispatch), Plan 23E (CAS Sync & Federated Search)

---

## 1. Executive Summary

In Plan 17, BaoClaw established the in-memory `FleetEventBus`—a high-performance Tokio broadcast hub that routes catalog mutations and invalidations across project cartridge sessions on a single machine. However, modern engineering pipelines frequently divide labor across physical nodes: code compilation on dedicated Linux builders, model training on remote GPU servers, and operator supervision on local desktop workstations.

Without cross-host event bridging, distributed nodes remain isolated data silos:

- A cloud build completing on Node A cannot notify Node B without slow polling.
- Stale dependencies across hosts cannot trigger reactive invalidation.
- Distributed teams cannot observe task progress across physical machines.

Plan 23C introduces the **Distributed Fleet Event Bus Bridge**:

1. **Multiplexed Mesh Event Tunnel**: Extends the local `FleetEventBus` onto Stream `0x03` of the secure Plan 23A mesh transport. Local events published to Tokio `broadcast` are transparently forwarded to authorized peer nodes.
2. **Anti-Echo & Loop Prevention**: Every distributed envelope is tagged with the creator's `origin_node_urn` and a `hop_count`. Nodes maintain an in-memory LRU deduplication ring buffer. Envelopes originating from `self` or previously processed are dropped instantly, preventing broadcast storms.
3. **Dynamic Subscription Filtering**: Nodes negotiate interest profiles via `MeshSubscriptionFilter`. A local workstation only receives events for project cartridges it explicitly tracks, preventing network flooding from unrelated remote workloads.
4. **Reactive Multi-Host Invalidation**: When a deliverable on Node A is modified or marked stale, Node B's local `ReactiveFreshnessProjection` (Plan 5) immediately cascades the invalidation through its local dependency DAG in sub-millisecond time.
5. **Zero-Disk-Write Isolation Invariant**: Enforces the established architectural rule: foreign projects never write to or pollute the local host's SQLite database files. Remote events invalidate local in-memory caches and trigger wake alerts, preserving clean local state.
6. **Resumable Partition Recovery**: If network connectivity drops (e.g., laptop sleep), the bridge uses sequence high-water marks to request missed events upon reconnection (leveraging the Plan 7 resumable watch protocol).

---

## 2. Goals and Non-goals

### Goals

1. **Sub-Millisecond Cross-Host Propagation**: Broadcast deliverable invalidations and catalog events across physical machines in < 5ms over LAN / Tailscale.
2. **Zero Broadcast Storms**: Eliminate infinite forwarding loops using origin tagging, hop limits (`MAX_HOPS = 3`), and sequence deduplication.
3. **Selective Bandwidth Optimization**: Filter cross-host event streams so nodes only receive events matching their active subscriptions.
4. **Seamless Integration with Plan 5 & Plan 16**: Remote events feed directly into the local `ReactiveFreshnessProjection` and `FederatedCatalog` without requiring architectural refactoring.
5. **Partition Tolerance**: Track per-peer sequence high-water marks and provide seamless reconciliation upon network reconnection.
6. **Zero Foreign Disk Pollution**: Strictly guarantee that remote catalog events never create uncoordinated records in local project SQLite databases.

### Non-goals

- Transporting multi-megabyte binary artifacts over the event bus (the bus carries lightweight metadata and invalidation envelopes; binary assets transfer via Plan 23E).
- Global distributed transactions or distributed locking (BaoClaw uses optimistic causality and eventual consistency).

---

## 3. Architecture & Data Flow

```text
┌─────────────────────────────────────────────────────────────────────────────────┐
│ Node A: Local Workstation (Director)            Node B: Remote Build Server     │
│                                                                                 │
│ ┌─────────────────────────┐                     ┌─────────────────────────┐     │
│ │ Local FleetEventBus     │                     │ Local FleetEventBus     │     │
│ │ (Tokio Broadcast)       │                     │ (Tokio Broadcast)       │     │
│ └────────────┬────────────┘                     └────────────▲────────────┘     │
│              │                                               │                  │
│              │ (Local CatalogEventEnvelope)                  │                  │
│ ┌────────────▼────────────┐                     ┌────────────┴────────────┐     │
│ │ MeshEventBridge (Sender)│                     │ MeshEventBridge (Recv)  │     │
│ │ - Injects origin_node   │                     │ - Anti-echo drop filter │     │
│ │ - Filters by Peer Sub   │                     │ - Zero-disk-write rule  │     │
│ └────────────┬────────────┘                     └────────────▲────────────┘     │
│              │                                               │                  │
│              │     Secure Mesh Multiplexed Stream (0x03)     │                  │
│              └───────────────────────────────────────────────┘                  │
│                                                                                 │
│ Node B Reception Actions:                                                       │
│ 1. De-duplicate: Drop if seen in LRU cache.                                     │
│ 2. Forward to Node B's local FleetEventBus broadcast channel.                  │
│ 3. Invalidate local in-memory FederatedCatalog cache for that URN.             │
│ 4. Trigger ReactiveFreshnessProjection to mark downstream assets STALE.        │
│ 5. Trigger active WakeSubscriptions (e.g. notify Telegram / Webhook).           │
└─────────────────────────────────────────────────────────────────────────────────┘
```

---

## 4. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── src/
│   ├── engine/catalog/
│   │   ├── event_bus.rs                  # Extend CatalogEventEnvelope with origin_node & hop_count
│   │   └── federation/mod.rs             # Invalidate local federated cache upon remote bus envelope
│   ├── mesh/
│   │   ├── mod.rs                        # Expose event bridge metrics in MeshStatus
│   │   ├── bridge.rs                     # [NEW] MeshEventBridge: cross-host event router & subscription engine
│   │   ├── dedup.rs                      # [NEW] DedupRingBuffer: bounded LRU filter for anti-echo protection
│   │   └── sync.rs                       # [NEW] EventCatchupSync: high-water mark catch-up protocol
│   └── startup.rs                        # Attach MeshEventBridge to FleetEventBus on daemon initialization
└── tests/
    └── mesh_event_bridge_tests.rs        # Hermetic multi-node event forwarding & loop prevention tests
```

---

## 5. Detailed Technical Specifications

### A. Extended Event Envelope (`src/engine/catalog/event_bus.rs`)

`CatalogEventEnvelope` is updated with mesh routing metadata:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEventEnvelope {
    pub seq: u64,
    pub timestamp: u64,
    pub source_project: String,
    pub urn: Option<String>,
    pub event: CatalogEvent,
    // Distributed Mesh Extensions
    #[serde(default)]
    pub origin_node: Option<String>,       // e.g., "urn:baoclaw:node:a1b2c3d4..."
    #[serde(default)]
    pub hop_count: u8,                     // Initial: 0, incremented at each hop
    #[serde(default)]
    pub correlation_id: Option<String>,   // Optional trace / DAG wave identifier
}
```

- When published locally on Node A: `origin_node = Some(local_node_urn)`, `hop_count = 0`.
- When received over the mesh: if `origin_node == Some(self.node_urn)` or `hop_count >= MAX_HOPS` (default: 3), the envelope is **discarded**.

### B. Anti-Echo Deduplication Engine (`src/mesh/dedup.rs`)

To prevent duplicate event processing in multi-peer mesh topologies:

```rust
pub struct DedupRingBuffer {
    seen_events: std::collections::HashSet<(String, u64)>, // (origin_node, seq)
    order: std::collections::VecDeque<(String, u64)>,
    capacity: usize, // Default: 4096
}

impl DedupRingBuffer {
    pub fn new(capacity: usize) -> Self { ... }

    /// Returns true if the event is fresh (not seen before).
    /// If fresh, records the event and evicts oldest if capacity exceeded.
    pub fn check_and_record(&mut self, origin_node: &str, seq: u64) -> bool { ... }
}
```

### C. Mesh Subscription Negotiation (`src/mesh/bridge.rs`)

When establishing a connection, nodes exchange `MeshSubscriptionFilter`:

```rust
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct MeshSubscriptionFilter {
    pub projects: Vec<String>,     // Subscribed project slugs (or ["*"] for all)
    pub categories: Vec<String>,   // ["artifact", "decision", "schema"]
    pub urn_prefixes: Vec<String>, // ["urn:baoclaw:artifact:core:"]
}
```

The bridge sender inspects the peer's filter before sending:

```rust
if peer_filter.matches(&envelope) {
    peer_channel.send_frame(MeshFrame::EventBroadcast(envelope)).await?;
}
```

### D. Zero-Disk-Write Reactive Invalidation (`src/engine/catalog/federation/mod.rs`)

When a remote `CatalogEventEnvelope` arrives at Node B:

1. The envelope is dispatched to Node B's local `FleetEventBus.publish_foreign(envelope)`.
2. The local `FederatedCatalog` receives the event and updates its in-memory cache:
   ```rust
   if let Some(ref urn) = envelope.urn {
       self.invalidate_cache_entry(urn);
   }
   ```
3. If Node B has local deliverables that depend on this URN (`IndexEntry.dependencies.contains(urn)`), their status in the reactive projection is immediately transitioned to `FreshnessStatus::Stale`.
4. **Disk Safety Guarantee**: The event is **never** written to `catalog-events.db` of any local project. It exists exclusively as an ephemeral in-memory invalidation signal.

### E. Network Partition Recovery & Resync (`src/mesh/sync.rs`)

Each node records `last_seen_seq: HashMap<String, u64>` mapping peer node IDs to their last received sequence number.

1. When a disconnected peer re-establishes an authenticated session, it sends:
   `EventSyncRequest { since_seq: last_seen_seq }`.
2. The sender queries its local SQLite event log (Plan 4 / Plan 7) for events matching the peer's subscription filter where `seq > since_seq`.
3. The sender batches and transmits missing events in order.
4. Normal real-time streaming resumes once catch-up completes.

---

## 6. Security Invariants & Red-Team Threat Model

| Threat                               | Mitigation                                                                                                                                                          |
| :----------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Broadcast Storms / Infinite Echo** | Strict origin node filtering (`origin == self` drop), `MAX_HOPS = 3` ceiling, and ring buffer deduplication.                                                        |
| **State Poisoning of Foreign Disks** | Remote events strictly mutate in-memory caches and freshness projections; local disk writes for foreign projects are forbidden.                                     |
| **Event Injection from Rogue Nodes** | Mesh transport accepts frames only from authenticated peers pinned in `mesh_peers.json`.                                                                            |
| **Bandwidth Flooding / DoS**         | Dynamic subscription filters ensure nodes only receive relevant project streams. Bridge egress employs a bounded queue (capacity: 1024); lagging peers are dropped. |
| **Replay of Stale Events**           | Monotonically increasing sequence numbers per origin node prevent processing out-of-order or stale events.                                                          |

---

## 7. Step-by-Step Implementation Tasks

### Phase 1: Envelope Enhancements (`src/engine/catalog/`)

- [x] Add `origin_node`, `hop_count`, and `correlation_id` fields to `CatalogEventEnvelope` in `src/engine/catalog/event_bus.rs`.
- [x] Update `FleetEventBus::publish` to populate `origin_node` and initialize `hop_count = 0`.
- [x] Add `FleetEventBus::publish_foreign` to re-broadcast remote events locally without incrementing local sequence counters.

### Phase 2: Deduplication & Subscription Filtering (`src/mesh/`)

- [x] Implement `DedupRingBuffer` in `src/mesh/dedup.rs` with hermetic unit tests.
- [x] Implement `MeshSubscriptionFilter` matching logic in `src/mesh/bridge.rs`.
- [x] Add subscription handshake frames (`0x0A`) to mesh transport negotiation.

### Phase 3: Mesh Event Bridge (`src/mesh/`)

- [x] Implement `MeshEventBridge` in `src/mesh/bridge.rs` connecting `FleetEventBus` broadcast receiver to peer channels.
- [x] Wire bridge ingress to `FleetEventBus::publish_foreign`.
- [x] Connect remote events to `FederatedCatalog` cache invalidation and `ReactiveFreshnessProjection`.

### Phase 4: Partition Resync & High-Water Mark Catch-Up (`src/mesh/`)

- [x] Implement `EventCatchupSync` in `src/mesh/sync.rs`.
- [x] Persist high-water mark sequence counters per peer in `~/.baoclaw/mesh_peers.json`.
- [x] Integrate catch-up query execution using circular history buffer replay.

---

## 8. Testing & Verification

1. **Deduplication Hermetic Tests**: Verified in `mesh::dedup::tests` and `mesh_event_bridge_tests::test_dedup_ring_buffer_comprehensive` that duplicate `(origin_node, seq)` tuples are dropped while distinct origins and sequences pass.
2. **Hop Ceiling Test**: Verified in `mesh_event_bridge_tests::test_event_bridge_anti_echo_and_hop_limit` that packets with `hop_count >= 3` are discarded before reaching the local bus.
3. **Anti-Echo Loop Prevention**: Verified in `mesh_event_bridge_tests::test_event_bridge_anti_echo_and_hop_limit` that inbound envelopes with `origin_node == self.node_urn` are dropped.
4. **Subscription Filtering Matrix**: Verified in `mesh_event_bridge_tests::test_mesh_subscription_filter_matrix` that project, category, and URN prefix filters correctly pass or drop envelopes.
5. **Zero-Disk-Write Verification**: Verified in `mesh_event_bridge_tests::test_end_to_end_two_daemon_mesh_event_bridge_zero_disk_writes` that processing foreign events across authenticated TCP Noise XX transport updates memory caches and freshness projections with zero byte mutations or new files on local disk.
6. **Partition Reconnection Resync Test**: Verified in `mesh_event_bridge_tests::test_partition_catchup_sync_coordinator` that missed sequence numbers are requested and ingested without duplicate pollution.

---

## 9. Implementation Log (2026-10-12)

- **Framing & Logical Stream Multiplexing (`baoclaw-core/src/mesh/framing.rs`)**:
  - Defined `EVENT_BUS_STREAM_ID = 0x03` and `MAX_HOPS = 3`.
  - Added wire opcodes: `SubscriptionFilter = 0x0A`, `EventSyncRequest = 0x0B`, `EventSyncResponse = 0x0C` with codec decoder support.
- **Envelope Mesh Extensions (`baoclaw-core/src/engine/catalog/event_bus.rs`)**:
  - Extended `CatalogEventEnvelope` with `origin_node`, `hop_count`, and `correlation_id` fields with default serde values.
  - Added `set_node_urn` on `FleetEventBus` to auto-stamp originating node URN on local broadcasts.
  - Implemented `FleetEventBus::publish_foreign` to re-broadcast foreign events without mutating local sequence counters.
- **Anti-Echo Deduplication Engine (`baoclaw-core/src/mesh/dedup.rs`)**:
  - Implemented `DedupRingBuffer` with default capacity 4,096 tracking `(origin_node, seq)` tuples using `HashSet` + `VecDeque` with O(1) amortized check and eviction.
- **Dynamic Subscription Filtering (`baoclaw-core/src/mesh/bridge.rs`)**:
  - Implemented `MeshSubscriptionFilter` matching project slugs, deliverable categories (`artifact`, `decision`, `schema`), and URN prefixes.
  - Filter frames exchanged on initial connection (`0x0A`) to eliminate unnecessary network traffic.
- **Mesh Event Bridge & Duplex Transport Integration (`baoclaw-core/src/mesh/bridge.rs`, `transport.rs`, `discovery.rs`)**:
  - Implemented `MeshEventBridge` with background Tokio broadcast subscriber and per-peer reader/writer tasks on split `Framed<TcpStream, MeshFrameCodec>` sockets.
  - Connected bridge to both incoming TCP listener (`handle_incoming_connection`) and outgoing client connections (`MeshClient::connect_stream`), including zero-touch LAN discovery auto-connects.
  - Implemented anti-echo checks (`origin_node == self.node_urn`), hop limit checks (`hop_count >= MAX_HOPS`), and foreign event delivery.
- **Partition Recovery Catch-Up Synchronization (`baoclaw-core/src/mesh/sync.rs`, `peers.rs`)**:
  - Implemented `EventCatchupSync`, `EventSyncRequest`, and `EventSyncResponse`.
  - Stored peer sequence high-water marks in `MeshPeer::last_seen_seq` persisted to `mesh_peers.json`.
  - Supported wrapped history replay across `VecDeque` ring buffer slices via `IntoIterator`.
- **Live Telemetry & CLI (`baoclaw-core/src/mesh/mod.rs`, `shared_client/mesh.rs`, `main.rs`)**:
  - Added bridge metrics (`bridge_active_peer_count`, `bridge_forwarded_event_count`, `bridge_received_event_count`) to `MeshStatus` and IPC `meshStatus`.
  - Updated `baoclaw mesh status` CLI to display active bridge peers and forwarded/received event counters.
- **Strict Zero-Disk-Write Isolation**:
  - Verified that remote catalog events invalidate in-memory `FederatedCatalog` caches and freshness projections without modifying local catalog files on disk.
- **Hermetic Integration Tests (`baoclaw-core/tests/mesh_event_bridge_tests.rs`)**:
  - Added 5 comprehensive integration tests covering anti-echo, hop limits, dedup ring buffer, subscription filter matrix, partition catch-up, and end-to-end two-node duplex Noise XX TCP event transport with zero-disk-write verification.
- **Documentation & Skills**:
  - Added Section 13.7 to `docs/INTERNALS.md`.
  - Added Section 6 to `.baoclaw/skills/fleet-mesh/SKILL.md`.
  - Updated `docs/README.zh-CN.md` with mesh transport and event bus bridge feature summary.
  - Updated `_plan/INDEX.md` marking Plan 23C completed.

---

## See also

- [Plan 07: Resumable Event Watch](2026-10-04-freshness-evolution-07-resumable-event-watch.md)
- [Plan 16: Cross-Project Asset & Dependency Tracking](2026-10-05-freshness-evolution-16-cross-project-asset-dependency-tracking.md)
- [Plan 17: Live Daemon Internal Cross-Workspace Event Bus & IPC Broadcast](2026-10-07-fleet-evolution-17-cross-workspace-ipc-event-bus.md)
- [Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport](2026-10-12-fleet-mesh-23a-identity-and-transport.md)
- [Plan 23B: Local Network Zero-Conf Peer Discovery & Pairing Protocol](2026-10-12-fleet-mesh-23b-lan-discovery-and-pairing.md)
- [Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Federated Meta-Tools](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)

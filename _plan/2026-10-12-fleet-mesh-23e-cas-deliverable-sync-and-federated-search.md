# Plan 23E: Content-Addressed Deliverable Transfer & Federated Omni-Search

> **Scope**: Implement verifiable content-addressed deliverable artifact transfer (CAS) and federated cross-node omni-search across the BaoClaw fleet mesh. Adopts standard crates (`sha2`, `aho-corasick`, `tokio-util`), enforces strict extraction/exfiltration boundaries across remote catalog queries, enables agents and operators to securely stream deliverables with SHA-256 chunk verification, and executes distributed hybrid semantic searches across memory and deliverables spanning all connected daemons.  
> **Target Date**: 2026-10-17  
> **Status**: Completed  
> **Depends on**: Plan 21 (Hybrid Semantic Deliverable Search), Plan 22 (Unified Search Tool), Plan 23A (Mesh Transport), Plan 23C (Event Bus Bridge), Plan 23D (Remote Team Dispatch)  
> **Blocks**: None (Culminating milestone of Phase 5 Fleet Mesh)

---

## 1. Executive Summary

With inter-daemon secure transport (Plan 23A), LAN discovery (Plan 23B), event federation (Plan 23C), and distributed DAG execution with inter-agent communication (Plan 23D) operational, the final challenge in the multi-host architecture is **Verifiable Asset Sharing and Global Cognitive Discovery**:

1. **The Distributed Asset Dilemma**: When a remote worker (Node B) produces a deliverable (e.g., a compiled binary, schema definition, or test benchmark report), the directing node (Node A) receives the metadata event (`urn:baoclaw:artifact:<project>:<id>`), but the actual bytes reside on Node B's local filesystem. If downstream tasks on Node A depend on this file, Node A must obtain the content securely and verifiably.
2. **The Fragmented Knowledge Dilemma**: Architectural decisions (ADRs/RFCs from Plan 18), episodic breakage cases (Plan 19), and deliverable assets are distributed across separate physical machines. An operator or agent at Home Base needs to search across the entire fleet to find prior decisions or assets without manually logging into each remote host.
3. **Data Extraction & Leak Prevention**: Querying remote nodes must never become an exfiltration vector for sensitive private projects or credentials. Remote queries must respect project tenant boundaries (`allowed_projects`) and undergo secret scrubbing.

Plan 23E solves these challenges using standard Rust libraries:

- **Content-Addressed Storage (CAS) Streaming**: Deliverable files are transferred on-demand over Stream `0x06` of the mesh transport using chunked streaming (256 KB chunks via `tokio-util`) verified against the asset's SHA-256 digest (`sha2` crate) from its `IndexEntry`. Incoming files are cached in `.baoclaw/cache/cas/<sha256>` with zero possibility of tampering or corruption.
- **Extraction-Guarded Federated Omni-Search**: Extends Plan 21 (Hybrid Semantic Search) and Plan 22 (`UnifiedSearchTool` & `/find`) to scatter queries across connected peers. Remote daemons execute local hybrid BM25 + dense vector searches against their `MemoryStore` and `CatalogStore`, strictly filtering records against the querying peer's `allowed_projects` policy and passing snippets through `ExtractionGuard` secret scrubbing. Home Base gathers and fuses them using Reciprocal Rank Fusion (RRF), displaying unified search results with node attribution badges (`[Node: gpu-server-01]`).
- **Unified Multi-Host Gateway Cockpit**: Consolidates `/mesh` and `/find` slash commands across CLI, TUI, Telegram, Web, Feishu, and WhatsApp gateways.

---

## 2. Goals and Non-goals

### Goals

1. **Verifiable Chunked Asset Streaming**: Stream deliverable files of arbitrary size across mesh nodes with end-to-end SHA-256 cryptographic integrity verification using `sha2`.
2. **Local Content Caching**: Cache verified remote assets in a content-addressed local store (`.baoclaw/cache/cas/<sha256>`), avoiding redundant network transfers for unchanged files.
3. **Federated Multi-Host Omni-Discovery**: Allow LLM agents and human operators to execute hybrid lexical + semantic searches across memory decisions, episodes, and deliverables residing on all connected peers.
4. **Extraction Protection & Tenant Isolation**: Strictly filter federated search results against configured `allowed_projects`, preventing unauthorized extraction of private projects or confidential memories.
5. **Reciprocal Rank Fusion Across Nodes**: Normalize and merge search result ranks from multiple remote nodes into a single coherent score ranking.
6. **Zero-Trust Transfer Verification**: Fail-closed verification: any chunk or file whose SHA-256 digest does not match the registered catalog metadata is rejected and purged immediately.
7. **Cross-Surface Cockpit Tooling**: Expose unified `/mesh status`, `/mesh peers`, `/mesh scan`, and `/find --mesh` commands across all gateway surfaces.

### Non-goals

- General-purpose peer-to-peer file sharing or BitTorrent-style swarming (transfers are point-to-point between cooperating paired daemons).
- Syncing entire arbitrary directories outside registered catalog deliverables.

---

## 3. Architecture & Data Flow

```text
┌─────────────────────────────────────────────────────────────────────────────────┐
│ Node A: Home Base / Local Workstation            Node B: Remote Build / GPU     │
│                                                                                 │
│ ┌─────────────────────────┐                     ┌─────────────────────────┐     │
│ │ UnifiedSearchTool /find │                     │ Peer Local Search       │     │
│ │ Query: "gpu memory pool"│                     │ (Catalog + MemoryStore) │     │
│ └────────────┬────────────┘                     └────────────▲────────────┘     │
│              │                                               │                  │
│              │  1. Federated Search Scatter (Stream 0x04)    │                  │
│              ├───────────────────────────────────────────────►                  │
│              │     (Project Filter: allowed_projects only)   │                  │
│              │                                               │                  │
│              │                                  ┌────────────┴────────────┐     │
│              │                                  │ ExtractionGuard Filter  │     │
│              │                                  │ (Redact secrets/keys)   │     │
│              │                                  └────────────┬────────────┘     │
│              │  2. Top-K Ranked Results with Scores (RRF)    │                  │
│              ◄───────────────────────────────────────────────┘                  │
│ ┌────────────▼────────────┐                                                     │
│ │ Local RRF Fusion Engine │                                                     │
│ │ Results:                │                                                     │
│ │ [Remote: gpu-01] RFC-12 │                                                     │
│ └────────────┬────────────┘                                                     │
│              │                                                                  │
│              │ Need deliverable artifact bytes?                                 │
│              │                                                                  │
│ ┌────────────▼────────────┐                     ┌─────────────────────────┐     │
│ │ CAS Client (Fetch)      │  3. FetchArtifact   │ CAS Server (Read)       │     │
│ │ URN: urn:baoclaw:...    ├────────────────────►│ Storage: /data/build/   │     │
│ │ SHA-256: e3b0c442...    │     (Stream 0x06)   └────────────┬────────────┘     │
│ └────────────▲────────────┘                                  │                  │
│              │       4. Chunked Stream (256 KB Chunks)       │                  │
│              ◄───────────────────────────────────────────────┘                  │
│ ┌────────────┴────────────┐                                                     │
│ │ Verify SHA-256 Digest   │ (sha2 crate verification)                           │
│ │ Write to Local Cache:   │                                                     │
│ │ .baoclaw/cache/cas/...  │                                                     │
│ └─────────────────────────┘                                                     │
└─────────────────────────────────────────────────────────────────────────────────┘
```

---

## 4. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── Cargo.toml                            # sha2 = "0.10", tokio-util = "0.7", aho-corasick = "1.1"
├── src/
│   ├── mesh/
│   │   ├── cas.rs                        # Content-Addressed Storage: chunk encoder, client fetch, server
│   │   ├── search.rs                     # FederatedSearchScatter: remote scatter-gather query engine
│   │   ├── extraction.rs                 # ExtractionGuard: tenant boundary check & secret scrubber
│   │   └── protocol.rs                   # Framing for CAS chunks and federated search queries
│   ├── tools/builtins/
│   │   └── unified_search_tool.rs        # Add scope: "mesh" parameter to search across peers
│   └── startup.rs                        # Initialize CAS cache directory and register mesh search handler
ts-ipc/
├── src/
│   ├── client.ts                         # Add mesh status/peers and federated find client methods
│   └── gateway/
│       └── commands/
│           ├── mesh.ts                   # Cross-surface /mesh command handler
│           └── find.ts                   # Update /find to support --mesh flag
└── tests/
    └── mesh_cas_and_search_tests.rs      # Hermetic tests verifying CAS transfer & federated search fusion
```

---

## 5. Detailed Technical Specifications

### A. Content-Addressed Storage Protocol (`src/mesh/cas.rs`)

Deliverables are addressed by URN and authenticated by SHA-256 via the `sha2` crate:

```rust
use sha2::{Digest, Sha256};

pub const CAS_CHUNK_SIZE: usize = 256 * 1024; // 256 KB chunks

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FetchArtifactRequest {
    pub urn: String,
    pub expected_sha256: String,
    pub start_offset: u64, // Resumable offset
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArtifactChunkFrame {
    pub urn: String,
    pub offset: u64,
    pub is_last: bool,
    pub data_base64: String,
}
```

- **Verification Lifecycle**:
  1. Node A requests `FetchArtifactRequest`.
  2. Node B verifies that the requested deliverable belongs to a project in Node A's `allowed_projects` allowlist.
  3. Node B reads the file in 256 KB chunks and streams `ArtifactChunkFrame` packets over Stream `0x06`.
  4. Node A writes chunks to a temporary staging file `.baoclaw/cache/cas/.tmp-<uuid>`.
  5. Node A computes rolling SHA-256 digest via `Sha256::new()`.
  6. Upon `is_last == true`, Node A asserts `computed_sha256 == expected_sha256`.
  7. If verified, atomic rename to `.baoclaw/cache/cas/<sha256>`.
  8. If verification fails, the temporary file is deleted and `Err(ChecksumMismatch)` is returned.

### B. Extraction-Guarded Federated Omni-Search (`src/mesh/search.rs`)

Extends Plan 22's `UnifiedSearchTool`:

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FederatedSearchRequest {
    pub query: String,
    pub categories: Vec<String>, // ["decision", "artifact", "episode", "all"]
    pub top_k: usize,            // Default: 10
    pub project_filter: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FederatedSearchResponse {
    pub peer_node_id: String,
    pub peer_alias: String,
    pub results: Vec<UnifiedSearchResultItem>,
    pub execution_ms: u64,
}
```

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnifiedSearchResultItem {
    pub urn: String,
    pub title: String,
    pub summary: String,
    pub score: f64,
    pub category: String,
    // Distributed Provenance & Locality
    pub locality: ExecutionLocality, // Local | Remote { node_urn, node_alias, owner_pubkey_hex }
    pub owner_pubkey_fingerprint: Option<String>,
}
```

- **Extraction Protection & Tenant Isolation Rules**:
  1. **Policy Gate**: When Node B receives `FederatedSearchRequest`, it checks the peer's `allowed_projects` in `mesh_peers.json`. If `allowed_projects` does not include the requested project, records from that project are excluded.
  2. **Secret Scrubbing**: Returned decision summaries and deliverable metadata are passed through `ExtractionGuard::scrub_outbound_content()` to prevent accidental credential leakage.
  3. **RRF Merge**: The gathering node applies Reciprocal Rank Fusion:
     $$\text{RRF}(d) = \sum_{m \in \text{Nodes}} \frac{1}{60 + \text{rank}_m(d)}$$
  4. Unified results are presented with locality and provenance badges: `[Locality: Remote @ gpu-server-01 (urn:baoclaw:node:8f2a...)]` vs `[Locality: Local]`.

---

## 6. Security Invariants & Red-Team Threat Model

| Threat                                         | Mitigation                                                                                                                                                                                |
| :--------------------------------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Tampered / Malicious Artifact Bytes**        | Every artifact is validated against its catalog SHA-256 hash using `sha2` before being moved to the verified cache. Mismatched bytes are purged immediately.                              |
| **Path Traversal via File Transfer**           | Artifacts are addressed strictly by URN and stored content-addressed by SHA-256 hash under `.baoclaw/cache/cas/`. File paths provided by remote nodes are never used directly.            |
| **Sensitive Decision Leaks**                   | Remote search queries honor `allowed_projects` configured in `mesh_peers.json`. Nodes never return decisions or deliverables for projects the querying peer is not authorized to inspect. |
| **Credential Exfiltration in Search Snippets** | Outbound snippets pass through `ExtractionGuard` pattern scrubbing, redacting API keys and tokens.                                                                                        |
| **Denial of Service via Heavy Transfers**      | CAS streaming enforces maximum transfer bandwidth limits and per-peer concurrent transfer caps (default: 2 active transfers per peer).                                                    |

---

## 7. Step-by-Step Implementation Tasks

### Phase 1: Content-Addressed Storage Engine (`src/mesh/`)

- [x] Implement `CasStore` in `src/mesh/cas.rs` for chunked streaming, file staging, and SHA-256 verification via `sha2`.
- [x] Enforce `allowed_projects` authorization check before serving artifact chunks.
- [x] Implement atomic cache persistence under `~/.baoclaw/cache/cas/<sha256>`.

### Phase 2: Federated Search Scatter-Gather (`src/mesh/`)

- [x] Implement `FederatedSearchScatter` in `src/mesh/search.rs`.
- [x] Update `UnifiedSearchTool` in `src/tools/builtins/unified_search_tool.rs` to support `scope: "mesh"` and `scope: "all"`.
- [x] Integrate `ExtractionGuard` secret scrubbing on search result snippets.
- [x] Implement multi-node Reciprocal Rank Fusion (RRF) result merging.

### Phase 3: Gateway & Client Consolidation (`ts-ipc/`)

- [x] Add `/mesh` slash command family in `ts-ipc/cli/commands/mesh.ts` and `commandBridge.ts`.
- [x] Add `--mesh` flag to `/find` in `ts-ipc/cli/commands/find.ts` and `commandBridge.ts`.
- [x] Render node badges (`[Node: <alias>]` / `[Locality: Remote @ <alias>]`) in CLI, TUI, and Gateway card responses.

---

## 8. Implementation Log & Verification

- **CAS Transfer Engine (`baoclaw-core/src/mesh/cas.rs`)**:
  - `CAS_STREAM_ID = 0x06` multiplexed framing over authenticated Noise XX transport.
  - 256 KB streaming chunks (`CAS_CHUNK_SIZE`), incremental `sha2::Sha256` hashing during ingestion.
  - `CasStagingReceiver` writes to `.tmp-<uuid>` staging file; cleans up automatically on drop if connection breaks or hash verification fails.
  - Atomic rename to `.baoclaw/cache/cas/<sha256>` once hash matches `expected_sha256`.
  - `CasStore::serve_artifact_request` enforces `MeshPeer::allows_project(&project)` tenant isolation.
- **Extraction-Guarded Federated Omni-Search (`baoclaw-core/src/mesh/search.rs`)**:
  - `FEDERATED_SEARCH_STREAM_ID = 0x08` multiplexed framing.
  - Parallel scatter-gather query execution with timeouts (`FederatedSearchScatter`).
  - Handler scrubs outbound snippets using `ExtractionGuard` (`[REDACTED_SECRET]`) and enforces tenant authorization.
  - Multi-peer result merging with Reciprocal Rank Fusion ($k=60$): $\sum \frac{1}{60 + \text{rank}}$.
  - Badging with remote execution locality: `[Locality: Remote @ <alias>]`.
- **Tool & IPC Integration**:
  - `UnifiedSearchTool` updated with `mesh_scatter` builder and `mesh_scope` ("local" | "mesh" | "all") handling.
  - IPC router and TypeScript RPC schemas updated with `mesh_scope` and node badges.
- **TypeScript Surfaces (`ts-ipc/`)**:
  - `/mesh` modular CLI command with `status`, `peers`, `scan`, `pending`, `approve`, `reject`, `block`, and `unblock` subcommands.
  - `/find --mesh` flag with `[Node: <alias>]` badges.
  - Gateway command bridge wired for Telegram, WhatsApp, Feishu, and Web surfaces.
- **Hermetic Integration Tests**:
  - `baoclaw-core/tests/mesh_cas_and_search_tests.rs`: All 6 tests passing (chunked transfer, SHA-256 verification, tamper rejection, tenant isolation, extraction secret scrubbing, multi-node RRF fusion).
  - All 1,432 unit and integration tests passing across Rust crates.
  - All 142 TypeScript tests passing cleanly.

> **Addendum — issue #114 revival (corrective):** The CAS deliverable-transfer half of this plan was wire-or-deleted in PR #84 (`216fdc1`) as a zero-traffic surface; PR #128 then scoped deliverable sync to interim channels (git-sync for deliverables, checksummed HTTPS releases for binaries, HTTP side-channel for live cross-node upgrades) pending an in-mesh path. Issue #114 re-implements the in-mesh CAS path over Stream `0x06` and supersedes that interim de-scope (see `docs/mesh-cas-interim-state.md`). Two corrections vs. the original plan text: (1) `CAS_CHUNK_SIZE` is **44 KiB**, not 256 KiB — snow's `TransportState::write_message` rejects any plaintext where `len + TAGLEN > 65535`, so each Noise XX transport message must stay under ~64 KiB after base64 + JSON envelope expansion; 44 KiB keeps the on-wire frame safely below that ceiling. (2) The router integration is `set_cas_leg` + `route_frame` arms (`CasFetchRequest`/`CasChunk`/`CasAck`) with `handle_cas_fetch`/`handle_cas_chunk`/`resolve_cas_ack` and `fetch_artifact` / `fetch_artifact_resume`, rather than the original `serve_artifact_request` method name. The federated-search half (Stream `0x08`) is unchanged and remains live.

---

## 8. Testing & Verification

1. **CAS Integrity Verification Tests**:
   - Write a 5 MB file on Node A.
   - Stream file chunks to Node B over mock mesh transport.
   - Verify Node B computes identical SHA-256 hash using `sha2` and writes to cache.
   - Intentionally tamper with a single byte in transit; verify Node B detects corrupt hash and rejects the file.
2. **Federated Search Fusion Test**:
   - Create distinct ADR decisions on Node A and Node B.
   - Run `/find --mesh` from Node A.
   - Verify results include decisions from both nodes, sorted by RRF rank, with accurate node attribution badges.
3. **Extraction & Tenant Isolation Test**:
   - Configure Node B to restrict Node A's access to `project-alpha`.
   - Run federated search for deliverables in `project-secret`.
   - Verify Node B filters out unauthorized records from the search response.

---

## See also

- [Plan 21: Fleet-Wide Hybrid Semantic Deliverable Search](2026-10-07-catalog-search-21-fleet-hybrid-semantic-search.md)
- [Plan 22: Unified Cognitive & Deliverable Search Tool](2026-10-07-runtime-tools-22-unified-search-tool.md)
- [Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport](2026-10-12-fleet-mesh-23a-identity-and-transport.md)
- [Plan 23C: Distributed Fleet Event Bus Bridge & Reactive State Federation](2026-10-12-fleet-mesh-23c-distributed-event-bus-bridge.md)
- [Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Consent Gate](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)

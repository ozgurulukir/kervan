# Plan 23E: Federated Omni-Search & Distributed Cognitive Discovery

> **Scope**: Implement extraction-guarded federated cross-node omni-search across the BaoClaw fleet mesh. Adopts standard crates (`aho-corasick`), enforces strict extraction/exfiltration boundaries across remote catalog queries, scrubs outbound secrets with `ExtractionGuard`, and executes distributed hybrid semantic searches across memory and deliverables spanning all connected daemons with Reciprocal Rank Fusion (RRF). Note: Deliverable transfer (CAS) has been formally de-scoped in favor of sanctioned out-of-band distribution (Git worktree sync for deliverables, HTTPS releases with SHA-256 checksums for binary distribution) per ADR §8.  
> **Target Date**: 2026-10-17  
> **Status**: Completed (Federated Omni-Search & RRF); Deliverable Transfer (CAS) formally de-scoped per ADR §8 (Wire-or-Remove Ledger, PR #84 / Issue #114)  
> **Depends on**: Plan 21 (Hybrid Semantic Deliverable Search), Plan 22 (Unified Search Tool), Plan 23A (Mesh Transport), Plan 23C (Event Bus Bridge), Plan 23D (Remote Team Dispatch)  
> **Blocks**: None (Culminating milestone of Phase 5 Fleet Mesh)

---

## 1. Executive Summary

With inter-daemon secure transport (Plan 23A), LAN discovery (Plan 23B), event federation (Plan 23C), and distributed DAG execution with inter-agent communication (Plan 23D) operational, the final challenge in the multi-host architecture is **Global Cognitive Discovery and Tenant-Isolated Search**:

1. **The Fragmented Knowledge Dilemma**: Architectural decisions (ADRs/RFCs from Plan 18), episodic breakage cases (Plan 19), and deliverable assets are distributed across separate physical machines. An operator or agent at Home Base needs to search across the entire fleet to find prior decisions or assets without manually logging into each remote host.
2. **Data Extraction & Leak Prevention**: Querying remote nodes must never become an exfiltration vector for sensitive private projects or credentials. Remote queries must respect project tenant boundaries (`allowed_projects`) and undergo secret scrubbing.
3. **Deliverable Transfer Rationalization**: Artifact and deliverable files are natively synchronized via Git worktrees and repositories, while binary updates are distributed via standard HTTPS release channels with SHA-256 integrity verification. As detailed in ADR §8, custom content-addressed transfer (CAS) was formally de-scoped to adhere to the Wire-or-Remove engineering invariant.

Plan 23E delivers:

- **Extraction-Guarded Federated Omni-Search (`src/mesh/search.rs`)**: Extends Plan 21 (Hybrid Semantic Search) and Plan 22 (`UnifiedSearchTool` & `/find`) to scatter queries across connected peers over Stream `0x08`. Remote daemons execute local hybrid BM25 + dense vector searches against their `MemoryStore` and `CatalogStore`, strictly filtering records against the querying peer's `allowed_projects` policy and passing snippets through `ExtractionGuard` secret scrubbing. Home Base gathers and fuses them using Reciprocal Rank Fusion (RRF), displaying unified search results with node attribution badges (`[Node: gpu-server-01]`).
- **Unified Multi-Host Gateway Cockpit**: Consolidates `/mesh` and `/find` slash commands across CLI, TUI, Telegram, Web, Feishu, and WhatsApp gateways.

---

## 2. Goals and Non-goals

### Goals

1. **Federated Multi-Host Omni-Discovery**: Allow LLM agents and human operators to execute hybrid lexical + semantic searches across memory decisions, episodes, and deliverables residing on all connected peers.
2. **Extraction Protection & Tenant Isolation**: Strictly filter federated search results against configured `allowed_projects`, preventing unauthorized extraction of private projects or confidential memories.
3. **Reciprocal Rank Fusion Across Nodes**: Normalize and merge search result ranks from multiple remote nodes into a single coherent score ranking.
4. **Cross-Surface Cockpit Tooling**: Expose unified `/mesh status`, `/mesh peers`, `/mesh scan`, and `/find --mesh` commands across all gateway surfaces.
5. **Fail-Loud Mesh Degradation**: Ensure searches explicitly requesting `--mesh` fail loudly if mesh connectivity is disabled or unreachable, rather than silently degrading to local results.

### Non-goals

- Custom P2P chunked file transfer daemon (de-scoped per ADR §8 in favor of Git worktree synchronization and HTTPS releases).
- General-purpose peer-to-peer file sharing or BitTorrent-style swarming.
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
│              │  1. Federated Search Scatter (Stream 0x08)    │                  │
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
│ └─────────────────────────┘                                                     │
│                                                                                 │
│ Note: Artifact file bytes are synchronized via Git worktrees or HTTPS releases  │
│ (see ADR §8 for sanctioned distribution procedures).                            │
└─────────────────────────────────────────────────────────────────────────────────┘
```

---

## 4. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── Cargo.toml                            # aho-corasick = "1.1", tokio = "1.0"
├── src/
│   ├── mesh/
│   │   ├── search.rs                     # FederatedSearchScatter: remote scatter-gather query engine
│   │   ├── extraction.rs                 # ExtractionGuard: tenant boundary check & secret scrubber
│   │   └── protocol.rs                   # Multiplexed framing for Stream 0x08 federated search
│   └── tools/builtins/
│       └── unified_search_tool.rs        # Add scope: "mesh" parameter to search across peers
ts-ipc/
├── src/
│   ├── client.ts                         # Add mesh status/peers and federated find client methods
│   └── gateway/
│       └── commands/
│           ├── mesh.ts                   # Cross-surface /mesh command handler
│           └── find.ts                   # Update /find to support --mesh flag
baoclaw-core/tests/
└── mesh_federated_search_tests.rs        # Hermetic tests verifying tenant isolation, scrubbing & RRF
```

---

## 5. Detailed Technical Specifications

### A. Content-Addressed Storage Protocol (`src/mesh/cas.rs`)

Deliverables are addressed by URN and authenticated by SHA-256 via the `sha2` crate:

````rust
### A. Deliverable Transfer De-scoping & Sanctioned Procedures

Custom content-addressed chunk streaming (`CasStore`, `FetchArtifactRequest`, `ArtifactChunkFrame`) was formally de-scoped from the daemon mesh protocol per ADR §8 (Issue #114) to maintain the Wire-or-Remove invariant.

Deliverables and software binaries are distributed via sanctioned out-of-band channels:
1. **Agent Deliverable & Worktree Synchronization**:
   - Deliverables produced during agent executions are committed and synchronized via Git repositories and isolated worktrees (`assert_worktree_containment`).
   - Deliverable metadata and asset provenance are cataloged in `CatalogStore` (`urn:baoclaw:artifact:<project>:<id>`).
2. **Binary Node Self-Updates & Release Distribution**:
   - Daemons and node binaries are distributed over authenticated HTTPS release channels.
   - Integrity is enforced using cryptographic SHA-256 checksums (`sha256sum -c`) before binary execution.

### B. Extraction-Guarded Federated Omni-Search (`src/mesh/search.rs`)

Extends Plan 22's `UnifiedSearchTool` over multiplexed Stream `0x08`:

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
````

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
| **Sensitive Decision Leaks**                   | Remote search queries honor `allowed_projects` configured in `mesh_peers.json`. Nodes never return decisions or deliverables for projects the querying peer is not authorized to inspect. |
| **Credential Exfiltration in Search Snippets** | Outbound snippets pass through `ExtractionGuard` pattern scrubbing, redacting API keys and tokens.                                                                                        |
| **Silent Degradation to Local Search**         | Explicit `--mesh` searches fail loudly when zero peers are connected or when mesh is disabled, preventing false confidence in partial results.                                            |
| **Cross-Tenant Worktree Pollution**            | Remote agent task execution remains confined strictly to designated Git worktrees via `assert_worktree_containment`. Directory traversal (`../`) is blocked.                              |

---

## 7. Step-by-Step Implementation Tasks

### Phase 1: Content-Addressed Storage Engine (De-scoped per ADR §8)

- [x] Formally de-scope `CasStore`, `FetchArtifactRequest`, and `ArtifactChunkFrame` (pruned in PR #84 / Issue #114 Wire-or-Remove Ledger).
- [x] Document sanctioned out-of-band artifact transfer and binary distribution procedures.

### Phase 2: Federated Search Scatter-Gather (`src/mesh/search.rs`)

- [x] Implement `FederatedSearchScatter` and `FederatedSearchDispatcher` in `src/mesh/search.rs`.
- [x] Update `UnifiedSearchTool` in `src/tools/builtins/unified_search_tool.rs` to support `scope: "mesh"` and `scope: "all"`.
- [x] Integrate `ExtractionGuard` secret scrubbing on search result snippets.
- [x] Implement multi-node Reciprocal Rank Fusion (RRF) result merging.
- [x] Enforce loud failures when mesh scope is requested without available peers or with mesh disabled.

### Phase 3: Gateway & Client Consolidation (`ts-ipc/`)

- [x] Add `/mesh` slash command family in `ts-ipc/cli/commands/mesh.ts` and `commandBridge.ts`.
- [x] Add `--mesh` flag to `/find` in `ts-ipc/cli/commands/find.ts` and `commandBridge.ts`.
- [x] Render node badges (`[Node: <alias>]` / `[Locality: Remote @ <alias>]`) in CLI, TUI, and Gateway card responses.

---

## 8. Architecture Decision Record (ADR): Option B De-scoping of CAS Deliverable Transfer

- **Context**:  
  Plan 23E originally envisioned a custom Content-Addressed Storage (CAS) engine (`CasStore`, `ArtifactChunkFrame`, `FetchArtifactRequest`) streaming 256 KB file chunks across mesh nodes over Stream `0x06`. During the codebase consolidation in PR #84 (commit `216fdc1`), unconsumed CAS stubs were removed to comply with the repo's strict Wire-or-Remove engineering invariant (`AGENTS.md`). In Issue #114, the team reviewed two options: Option A (re-implement minimal CAS) versus Option B (formal de-scoping).
- **Decision (Option B)**:  
  Formally de-scope custom CAS chunk streaming from the BaoClaw core mesh protocol. The codebase will not carry an unconsumed, custom transport layer for binary chunks.
- **Sanctioned Distribution Procedures**:
  1. _Agent Deliverables_: Agent deliverables and code changes are transferred via native Git repository synchronization (branches, worktrees, and `git fetch`/`checkout`). Worktrees are strictly verified via `assert_worktree_containment`. Deliverable metadata is registered in `CatalogStore`.
  2. _Binary Node Self-Updates_: Cross-node daemon binaries and tools are distributed over authenticated HTTPS release channels accompanied by detached SHA-256 checksums (`sha256sum -c`) before installation.
- **Consequences**:
  - Eliminates dead protocol residue and complex chunked reassembly logic from the daemon core.
  - Preserves system security invariants by relying on battle-tested Git transport and standard HTTPS package distribution.
  - Plan 23E status and documentation accurately reflect codebase capabilities (Federated Omni-Search completed; CAS de-scoped).

---

## 9. Implementation Log & Verification

- **Extraction-Guarded Federated Omni-Search (`baoclaw-core/src/mesh/search.rs`)**:
  - `FEDERATED_SEARCH_STREAM_ID = 0x08` multiplexed framing over authenticated Noise XX transport.
  - Parallel scatter-gather query execution with timeouts (`FederatedSearchScatter`).
  - Handler scrubs outbound snippets using `ExtractionGuard` (`[REDACTED_SECRET]`) and enforces tenant authorization via `allowed_projects`.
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
  - `baoclaw-core/tests/mesh_federated_search_tests.rs`: All 8 tests passing:
    1. `test_reciprocal_rank_fusion_across_nodes`
    2. `test_fused_mesh_scope_reports_degradation_instead_of_silence`
    3. `test_mesh_scope_fails_loud_with_zero_connected_peers`
    4. `test_unified_search_tool_with_mesh_scope_and_attribution_badges`
    5. `test_mesh_scope_fails_loud_when_mesh_disabled`
    6. `test_federated_search_project_filter_refuses_unauthorized_project`
    7. `test_federated_search_tenant_isolation_and_secret_scrubbing`
    8. `test_federated_search_end_to_end_over_stream_0x08`

---

## 10. Testing & Verification

1. **Tenant Isolation & Secret Scrubbing Test**:
   - Configure remote peer with `allowed_projects` allowlist.
   - Verify unauthorized project search queries return forbidden/filtered results.
   - Verify outbound snippet redaction scrubs API tokens and secrets via `ExtractionGuard`.
2. **Federated Search Fusion & RRF Test**:
   - Execute search across simulated local and remote nodes with overlapping items.
   - Verify results are fused via Reciprocal Rank Fusion ($k=60$) and tagged with node provenance badges.
3. **Fail-Loud Mesh Degradation Tests**:
   - Query `--mesh` scope when mesh is disabled or when zero peers are connected.
   - Assert system fails loudly with actionable error rather than silently returning local hits.

---

## See also

- [Plan 21: Fleet-Wide Hybrid Semantic Deliverable Search](2026-10-07-catalog-search-21-fleet-hybrid-semantic-search.md)
- [Plan 22: Unified Cognitive & Deliverable Search Tool](2026-10-07-runtime-tools-22-unified-search-tool.md)
- [Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport](2026-10-12-fleet-mesh-23a-identity-and-transport.md)
- [Plan 23C: Distributed Fleet Event Bus Bridge & Reactive State Federation](2026-10-12-fleet-mesh-23c-distributed-event-bus-bridge.md)
- [Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Consent Gate](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)

# Plan 16: Cross-Project (Multi-Workspace) Asset & Dependency Tracking

> **Scope**: Extend the Asset Catalog, Causality Graph, and Freshness Engine across multiple workspaces and repositories,
> enabling cross-project deliverable dependencies, multi-repo lineage tracing (`why`), and fleet-wide freshness gates.
> **Target Date**: 2026-10-08
> **Status**: Completed
> **Depends on**: [Plan 05: Reactive Freshness Projection](2026-10-04-freshness-evolution-05-reactive-freshness-projection.md), [Plan 06: Optimistic Concurrency and Atomic Deliverables](2026-10-04-freshness-evolution-06-optimistic-concurrency-and-atomic-deliverables.md), [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md), [Plan 08C: Multi-Project Fleet & Dispatch](08c-multiproject-fleet-and-dispatch.md), [Plan 10: Causality & Time-Travel Remote Surfaces](2026-10-05-freshness-evolution-10-causality-and-time-travel-surfaces.md)
> **Blocks**: none

---

## 1. Executive Summary

BaoClaw's catalog system uses a globally namespaced URN format: `urn:baoclaw:<category>:<project>:<id>`. However, each repository or workspace currently manages its own isolated SQLite event store (`.baoclaw/catalog-events.db`) and local freshness projection.

In modern multi-repo environments and polyrepo microservice fleets, deliverables produced in one project (e.g. `urn:baoclaw:artifact:proto-repo:build/gen.proto` or `urn:baoclaw:artifact:shared-sdk:dist/bundle.d.ts`) serve as direct upstream dependencies for other projects (e.g. `urn:baoclaw:artifact:web-client:src/api.ts`). Today:

1. **Isolated Traversal**: `CausalityGraph` cannot traverse across project boundaries to explain why an artifact in Project B is stale when Project A's schema changed.
2. **Blind Freshness**: `FreshnessEngine` in Project B cannot evaluate file hashes or git revisions residing in Project A's directory.
3. **No Cross-Project Deliverable Gates**: Autonomous agents executing a task DAG in Project B cannot verify or wait for deliverables produced by an agent team in Project A.

This plan integrates `ProjectRegistry` (`~/.baoclaw/projects.json`) with `CatalogStore` to create a **Federated Multi-Project Catalog**:

1. **Federated Catalog Hub (`FederatedCatalog`)**: Automatically resolves `urn:baoclaw:<cat>:<project>:<id>` to the correct project workspace directory and event store via `ProjectRegistry`.
2. **Cross-Project Causality Lineage (`CrossProjectLineage`)**: Connects W3C PROV causal graphs across projects, enabling seamless `why` root-cause traces from downstream applications to upstream library commits.
3. **Fleet Freshness & Invalidation Cascades**: Propagates deliverable invalidation events across project boundaries so downstream repositories immediately reflect upstream staleness.
4. **Fleet Tooling & Deliverable Gates**: Empowers `CatalogTool` and `TeamTool` with fleet-wide deliverable resolution and introduces `bao-team catalog fleet` CLI commands.

---

## 2. Goals and Non-goals

### Goals

1. **Federated URN Resolution**: Resolve any valid `urn:baoclaw:<category>:<project>:<id>` by looking up `<project>` in `ProjectRegistry` and accessing its catalog instance.
2. **Cross-Project Causality Traversal**: Enable `CausalityGraph::trace_why` to traverse `wasDerivedFrom` edges pointing to external project URNs, stitching upstream activity and git provenance into a unified causal tree.
3. **Cross-Project Freshness Evaluation**: Allow `FreshnessEngine` and `FreshnessProjection` to verify the staleness of upstream external deliverables using the upstream project's SQLite store and git commit status.
4. **Fleet-Wide Event Subscriptions**: Allow `CatalogWatchStream` in Project B to listen to deliverable invalidation/production events emitted by Project A.
5. **Multi-Project Deliverable Gates in `TeamTool`**: Support cross-project dependency requirements in multi-agent DAGs (`required_deliverables: ["urn:baoclaw:artifact:core-sdk:types.d.ts"]`).
6. **Fleet Inspection CLI & IPC**: Introduce `bao-team catalog fleet` and JSON-RPC `catalogFleetStatus` to display deliverable freshness across all registered workspaces.

### Non-goals

- Merging all project SQLite databases into a single giant database; projects retain independent, git-friendly `.baoclaw/catalog-events.db` files.
- Implementing automatic network fetch / git clone of unregistered projects; projects must be registered in `~/.baoclaw/projects.json`.
- Modifying cross-process sandboxing boundaries; file reads across workspaces follow existing read-only sandbox permissions.

---

## 3. Design Decisions & Trade-Offs

| Decision                                                                        | Alternative Rejected                                            | Why                                                                                                                                       |
| ------------------------------------------------------------------------------- | --------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| Federated delegation over `ProjectRegistry`                                     | Single central SQLite database in `~/.baoclaw/`                 | Preserves local repository autonomy, per-repo git commit tracking, and project-isolated branching without monolithic database contention. |
| Lazy cross-project store caching (`Arc<RwLock<HashMap<String, CatalogStore>>>`) | Opening all registered project databases on startup             | Fast daemon startup; only projects with active cross-project dependency links are opened into memory.                                     |
| Read-only cross-project queries (`SQLITE_OPEN_READ_ONLY`)                       | Permitting Project B to write directly to Project A's event log | Enforces single-writer isolation; Project B cannot corrupt or append events to Project A's event log.                                     |
| Cross-project invalidation via IPC event bus                                    | Polling file systems of other repositories                      | Instant reaction to deliverable changes with zero disk I/O polling overhead.                                                              |

---

## 4. File Structure & Target Modules

```text
baoclaw-core/
  src/
    engine/catalog/
      mod.rs                        # Export federation module
      federation.rs                 # FederatedCatalog coordinator resolving multi-project stores
      federation/
        resolver.rs                 # ProjectRegistry URN and path resolution
        cross_lineage.rs            # Cross-project causality tree stitching
        fleet_query.rs              # Fleet-wide status aggregation
      store.rs                      # Integrate FederatedCatalog with CatalogStore
    engine/projects.rs              # Add catalog path discovery helpers to ProjectRegistry
    tools/builtins/
      catalog_tool.rs               # Support cross-project queries in CatalogTool
      team_tool.rs                  # Support cross-project deliverable gates in task DAGs
    bin/
      bao-team.rs                   # Add "catalog fleet" subcommand
  tests/
    cross_project_catalog_tests.rs  # End-to-end multi-workspace tests
```

---

## 5. Architecture & Data Flow

```text
┌─────────────────────────────────────────────────────────────────────────────┐
│                            BaoClaw Daemon                                   │
│                                                                             │
│   ┌──────────────────────────────────────────────────────────────────────┐  │
│   │                 FederatedCatalog Coordinator                         │  │
│   │   • project_slug -> CatalogStore cache                               │  │
│   │   • ProjectRegistry (~/.baoclaw/projects.json)                       │  │
│   └───────┬──────────────────────────────────────────────────────┬───────┘  │
│           │                                                      │          │
│           │ urn:baoclaw:artifact:shared-lib:...                  │ urn:...  │
│           ▼                                                      ▼          │
│   ┌───────────────────────────────┐      ┌───────────────────────────────┐  │
│   │    Project A: "shared-lib"    │      │    Project B: "web-client"    │  │
│   │  (/home/user/src/shared-lib)  │      │  (/home/user/src/web-client)  │  │
│   │                               │      │                               │  │
│   │  .baoclaw/catalog-events.db   │◄─────┤  Dependencies:                │  │
│   │  [seq 42: types.d.ts created] │      │  urn:baoclaw:artifact:        │  │
│   │  Status: FRESH                │      │    shared-lib:types.d.ts      │  │
│   └───────────────────────────────┘      └───────────────────────────────┘  │
│                                                                             │
└─────────────────────────────────────────────────────────────────────────────┘
```

---

## 6. Detailed Technical Specifications

### 6.1 `FederatedCatalog` Coordinator

```rust
pub struct FederatedCatalog {
    registry: Arc<ProjectRegistry>,
    stores: Arc<RwLock<HashMap<String, CatalogStore>>>,
}

impl FederatedCatalog {
    pub fn new(registry: Arc<ProjectRegistry>) -> Self {
        Self {
            registry,
            stores: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Resolve a project slug to its corresponding CatalogStore.
    pub async fn get_store_for_project(&self, project_slug: &str) -> Result<CatalogStore, CatalogError> {
        {
            let cache = self.stores.read().await;
            if let Some(store) = cache.get(project_slug) {
                return Ok(store.clone());
            }
        }

        let projects = self.registry.list().await;
        let entry = projects
            .iter()
            .find(|p| p.id == project_slug || Path::new(&p.cwd).file_name().and_then(|s| s.to_str()) == Some(project_slug))
            .ok_or_else(|| CatalogError::InvalidUrn(format!("Project '{}' not registered in fleet", project_slug)))?;

        let db_path = PathBuf::from(&entry.cwd).join(".baoclaw").join("catalog-events.db");
        let store = CatalogStore::open(&db_path).await?;

        let mut cache = self.stores.write().await;
        cache.insert(project_slug.to_string(), store.clone());
        Ok(store)
    }

    /// Resolve an arbitrary URN to its target project store and entry.
    pub async fn resolve_urn(&self, urn: &str) -> Result<(CatalogStore, IndexEntry), CatalogError> {
        let (_, project, _) = IndexEntry::parse_urn(urn)?;
        let store = self.get_store_for_project(&project).await?;
        let entry = store.get(urn).await.ok_or_else(|| CatalogError::NotFound(urn.to_string()))?;
        Ok((store, entry))
    }
}
```

### 6.2 Cross-Project Causality Traversal (`cross_lineage.rs`)

When expanding a node in `CausalityGraph::trace_why`:

1. Check if an incoming edge `wasDerivedFrom` references an external project URN (`part[3] != current_project`).
2. Query `FederatedCatalog::resolve_urn(external_urn)` to retrieve the upstream entry.
3. Fetch the upstream project's `CausalityGraph` and attach the upstream sub-tree to the downstream graph.
4. Mark the bridge edge with `is_cross_project: true` and the originating project slug.

### 6.3 Fleet Status Matrix Data Shape (`fleet_query.rs`)

```json
{
  "projects": [
    {
      "project_slug": "shared-sdk",
      "cwd": "/home/user/src/shared-sdk",
      "artifact_count": 14,
      "fresh_count": 14,
      "stale_count": 0,
      "last_updated": "2026-10-05T17:00:00Z"
    },
    {
      "project_slug": "web-client",
      "cwd": "/home/user/src/web-client",
      "artifact_count": 32,
      "fresh_count": 30,
      "stale_count": 2,
      "stale_reasons": [
        "Upstream deliverable urn:baoclaw:artifact:shared-sdk:types.d.ts was modified"
      ],
      "last_updated": "2026-10-05T18:15:00Z"
    }
  ]
}
```

---

## 7. Step-by-Step Implementation Tasks

- [x] **16.1 `FederatedCatalog` Architecture**:
  - Implement `FederatedCatalog` in `baoclaw-core/src/engine/catalog/federation/`.
  - Connect with `ProjectRegistry` (`~/.baoclaw/projects.json`) for slug $\leftrightarrow$ workspace resolution.
  - Implement caching and auto-refresh for open `CatalogStore` instances.
- [x] **16.2 Cross-Project URN Addressing**:
  - Enhance `CatalogStore::get` and `CatalogStore::find_by_path` to delegate cross-project URNs to `FederatedCatalog`.
  - Ensure read-only isolation across workspaces (`SQLITE_OPEN_READ_ONLY`).
- [x] **16.3 Multi-Repo Causality Graph Stitching**:
  - Extend causality explanation (`stitch_cross_project_why`) to stitch upstream lineage across different workspace SQLite databases.
  - Render cross-project boundaries clearly in notes, ASCII, and JSON why outputs (`[Project A] -> [Project B]`).
- [x] **16.4 Cross-Project Freshness Invalidation**:
  - Update `CatalogStore::check_freshness` to verify content hashes of external project deliverable dependencies.
  - Propagate invalidation events when upstream deliverables change.
- [x] **16.5 Tooling & Task DAG Integration**:
  - Expand `CatalogTool` with `fleet` and `cross_project` support in schema and prompt instructions.
  - Add deliverable pre-flight check in `TeamTool` for `required_deliverables: ["urn:..."]` failing fast if missing or stale.
- [x] **16.6 CLI & IPC Commands**:
  - Add `bao-team catalog fleet` command showing cross-project freshness matrix.
  - Add `catalogFleetStatus` IPC method in daemon router and shared client.
  - Add unit and multi-workspace integration tests in `baoclaw-core/tests/cross_project_catalog_tests.rs`.

---

## 8. Acceptance Criteria

1. **Given** two registered projects $A$ and $B$, **when** Project $B$ registers a deliverable derived from `urn:baoclaw:artifact:A:schema.json`, **then** the URN resolves correctly without requiring absolute path hacking.
2. **Given** a cross-project dependency, **when** running `why` on the downstream artifact in Project $B$, **then** the causal tree displays the upstream activity, git commit, and model from Project $A$.
3. **Given** Project $A$'s deliverable is updated with a new content hash, **when** checking freshness of Project $B$'s deliverable, **then** it immediately reports `STALE` with the reason indicating upstream modification.
4. **Given** `TeamTool` running a task DAG with a cross-project `required_deliverables` gate, **when** the upstream deliverable is missing, **then** execution pauses or fails with an actionable error.
5. **Given** `bao-team catalog fleet`, **when** executed, **then** it lists all registered projects and their deliverable health statuses in a clean tabular view.

---

## 9. Rollout and Rollback

- **Rollout**: Additive enhancement to `baoclaw-core` engine and `bao-team` CLI. Existing single-project workflows operate with zero behavior change.
- **Rollback**: Revert `baoclaw-core/src/engine/catalog/federation/` and related tooling changes; existing project SQLite databases remain valid.

---

## 10. Implementation Log with Deviations

| Date       | Task                             | Done | Deviation                                                   | Rationale                                                                                                                                                                                                                                                         | Follow-up                                        |
| ---------- | -------------------------------- | ---- | ----------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------ |
| 2026-10-05 | Plan Creation                    | Yes  | None                                                        | Established Cross-Project Asset & Dependency Tracking plan                                                                                                                                                                                                        | —                                                |
| 2026-10-06 | 16.1 Federated Coordinator       | Yes  | Modular `federation/` package                               | Separated resolver, fleet_query, and cross_lineage to keep file length <=200                                                                                                                                                                                      | Clean modular structure                          |
| 2026-10-06 | 16.2 Read-Only Store Isolation   | Yes  | None                                                        | Implemented `CatalogStore::open_read_only` with `SQLITE_OPEN_READ_ONLY`                                                                                                                                                                                           | Verified zero-mutation safety                    |
| 2026-10-06 | 16.3 Causality Lineage Stitching | Yes  | None                                                        | Implemented `stitch_cross_project_why` linking upstream causality steps and root cause                                                                                                                                                                            | Verified in integration tests                    |
| 2026-10-06 | 16.4 Content Hash & Staleness    | Yes  | None                                                        | Added content hash mismatch and upstream staleness check in `check_freshness`                                                                                                                                                                                     | Verified in integration tests                    |
| 2026-10-06 | 16.5 Tool Pre-Flight Gate        | Yes  | None                                                        | Added `required_deliverables` pre-flight gate check to `TeamTool` and `fleet` action to `CatalogTool`                                                                                                                                                             | Tested fail-fast behavior                        |
| 2026-10-06 | 16.6 CLI & Multi-Workspace Tests | Yes  | None                                                        | Implemented `bao-team catalog fleet [--json]`, `catalogFleetStatus` IPC, and 5 integration tests                                                                                                                                                                  | All tests pass                                   |
| 2026-10-06 | Review & Audit                   | Yes  | Uninitialized project handling & read-only isolation guards | `locate_catalog_db` returns `None` when no db exists; `CatalogStore` tracks `read_only: bool` rejecting mutations with actionable errors; `fleet_query.rs` refactored to keep files <=200 lines; local slug derived from cwd; added 2 integration tests (7 total) | Verified with 7 integration tests and full suite |

---

## 11. Definition of Done

- All tasks 16.1–16.6 completed.
- `cargo check`, `cargo clippy --all-targets --all-features`, and `cargo test` pass with zero warnings.
- Multi-workspace integration tests pass using temporary directories for Project A and Project B.

---

## 12. Planned vs As-Built Symbol Reconciliation

| Planned Symbol        | As-Built Symbol / File                                                                                 | Status    | Notes                                                                                                                                                                        |
| --------------------- | ------------------------------------------------------------------------------------------------------ | --------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `CrossProjectLineage` | `stitch_cross_project_why` in `baoclaw-core/src/engine/catalog/federation/cross_lineage.rs:14`         | `RENAMED` | Implemented as a free function in `cross_lineage.rs` (split from the federation module to satisfy the <=200 line limit); no code alias kept — rename mapping documented here |
| `CatalogWatchStream`  | `CatalogWatch` in `ts-ipc/gateway/catalogWatch.ts:22` & `catalogWatch` IPC in `ts-ipc/protocol.ts:153` | `RENAMED` | Resumable event watch stream implemented in TypeScript Gateway SDK and IPC protocol; no code alias kept                                                                      |

Overlap note (Issue #117): the functional goal of cross-project asset dependency tracking is covered by the existing federation/mesh surfaces — `stitch_cross_project_why` (causality stitching), `FederatedCatalog::handle_fleet_event` + `catalog/event_bus.rs` (fleet-wide invalidation), and `index_all_fleet_projects` (fleet-wide indexing). A separate dependency-tracking surface is not planned; the planned names above map onto these as-built capabilities.

---

## See also

- [Plan 11: Multi-Workspace & Project Discovery Tool (ProjectTool)](2026-10-05-runtime-tools-11-project-tool.md)
- [Plan 05: Reactive Freshness Projection](2026-10-04-freshness-evolution-05-reactive-freshness-projection.md)
- [Plan 06: Optimistic Concurrency and Atomic Deliverables](2026-10-04-freshness-evolution-06-optimistic-concurrency-and-atomic-deliverables.md)
- [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md)
- [Plan 08C: Multi-Project Fleet & Dispatch](08c-multiproject-fleet-and-dispatch.md)
- [Plan 10: Causality & Time-Travel Remote Surfaces](2026-10-05-freshness-evolution-10-causality-and-time-travel-surfaces.md)
- [Engineering Plans Index](INDEX.md)

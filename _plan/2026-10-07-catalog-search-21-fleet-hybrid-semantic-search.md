# Plan 21: Fleet-Wide Hybrid Semantic Deliverable Search

> **Scope**: Implement a fleet-wide hybrid search engine over all registered deliverables, artifacts, and specifications across projects in the fleet. Combines BM25 lexical token matching with dense vector semantic search, merged via Reciprocal Rank Fusion (RRF), indexing URNs, titles, descriptions, schema metadata, and deliverable content excerpts.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 16 (Federated Catalog & Cross-Project Tracking), Plan 04 (Event-Sourced Catalog), Plan 11 (Project Discovery Tool), Plan 20B (typed `catalog.search` config)  
> **Blocks**: Plan 22 (Unified Cognitive & Deliverable Search Tool)

---

## 1. Executive Summary

In Plan 16, BaoClaw introduced the `FederatedCatalog`, linking deliverables across all registered projects in the fleet. However, searching for deliverables currently relies on naive substring filtering on item names or relative paths in `CatalogTool`.

As a fleet grows to multiple services, micro-frontends, shared libraries, and documentation repositories:

1. **Vocabulary Mismatch**: An agent looking for "user authentication session validation" cannot find `urn:baoclaw:artifact:auth-service:jwt_verifier.rs` if the filename doesn't match the exact search tokens.
2. **Missing Content Awareness**: Deliverable descriptions and markdown bodies (e.g. RFC sections, schema summaries, OpenAPI route definitions) are not indexed or searchable without manually reading each file.
3. **No Cross-Fleet Relevance Ranking**: Substring search returns unranked, flat lists without scoring importance, freshness, or semantic relevance.

This plan introduces **Fleet-Wide Hybrid Semantic Deliverable Search**:

- **Deliverable Content Ingester**: Extracts searchable text chunks from deliverables (URN tokens, category, description, markdown headers, code comments, schema excerpts).
- **BM25 Lexical Engine**: Tokenizes and indexes symbols, identifiers, and URNs for precision matching of exact technical terms.
- **Dense Vector Semantic Engine**: Generates compact embeddings (using local embedding runtime or API client) for conceptual matching.
- **Reciprocal Rank Fusion (RRF)**: Merges lexical and vector ranking lists into a balanced relevance score without fragile hyperparameter tuning.
- **Incremental Index Updates**: Listens to catalog event logs and event bus invalidations (Plan 17) to incrementally update the search index in real time.

---

## 2. Goals and Non-goals

### Goals

1. **High Relevance Discovery**: Find deliverables by natural language intent as easily as by exact symbol or URN.
2. **Cross-Fleet Coverage**: Index all workspaces registered in `ProjectRegistry` without requiring manual per-project configuration.
3. **Fast Local Querying**: Sub-10ms BM25 scoring and sub-50ms hybrid retrieval for typical fleet sizes (< 5,000 deliverables).
4. **Offline Resilience**: Fully operational in purely offline environments (BM25 only or local embedding model) when external API keys are unavailable.
5. **Freshness & Invalidation Awareness**: Incorporate deliverable freshness status (`Green` vs `Red`) into search result badges and ranking.

### Non-goals

- Full-text indexing of gigabytes of raw binary assets; indexing is strictly scoped to text deliverables, specifications, RFCs, and schemas up to a bounded excerpt size (e.g., 64KB per asset).
- Replacing code repository search (e.g., `git grep` / `grep_tool`); this engine focuses on registered catalog deliverables and their architectural metadata.

---

## 3. Touch Surface & Semantic Grouping

The implementation spans three primary semantic surfaces:

### A. Catalog Search Engine Core (`baoclaw-core/src/engine/catalog/search/`)

- `bm25.rs` _(new)_: Inverted index and BM25 scoring implementation over deliverable documents.
- `vector.rs` _(new)_: Vector similarity index (cosine similarity) with optional local embedding or API fallback.
- `indexer.rs` _(new)_: Document ingestion pipeline (tokenization, schema extraction, excerpt chunking).
- `hybrid.rs` _(new)_: Reciprocal Rank Fusion (RRF) combining BM25 and vector results with freshness weighting.
- `mod.rs`: Public API for search engine initialization and querying.

### B. Fleet Federation & Invalidation Hooks (`baoclaw-core/src/engine/catalog/federation/`)

- `fleet_search.rs` _(new)_: Federation coordinator aggregating search across local and remote project catalog indices.
- `federation/mod.rs` (`spawn_bus_listener` / `handle_fleet_event`): Update search index upon receiving `CatalogEvent::EntryUpdated` or `CatalogEvent::EntryInvalidated` from peer daemons.

### C. Tool & CLI Surfaces (`baoclaw-core/` & `ts-ipc/`)

- `tools/builtins/catalog_tool.rs`: Upgrade `CatalogTool` action `search` with `--hybrid` and semantic relevance scores.
- `startup.rs`: Initialize `CatalogSearchEngine` during daemon boot and schedule background catalog indexing.
- `tests/fleet_hybrid_search_tests.rs` _(new)_: Multi-project search test suite verifying semantic and lexical discovery.

---

## 4. Architecture & Data Flow

```text
┌────────────────────────────────────────────────────────┐
│                   Registered Fleet                     │
│  Workspace A (auth)   Workspace B (core)   Workspace C │
└───────────┬───────────────────┬───────────────────┬────┘
            │                   │                   │
            ▼                   ▼                   ▼
    [Catalog Store]     [Catalog Store]     [Catalog Store]
            │                   │                   │
            └───────────────────┼───────────────────┘
                                │ (Catalog Events / Scan)
                                ▼
               ┌─────────────────────────────────┐
               │    Deliverable Document Chunk   │
               │  - URN / Title / Project        │
               │  - Description & Metadata       │
               │  - Markdown / Schema Excerpt    │
               └────────────────┬────────────────┘
                                │
               ┌────────────────┴────────────────┐
               ▼                                 ▼
    ┌────────────────────┐            ┌────────────────────┐
    │ BM25 Inverted Index│            │ Dense Vector Index │
    │ (exact identifiers,│            │ (semantic concepts,│
    │  URNs, symbols)    │            │  synonyms, intent) │
    └──────────┬─────────┘            └──────────┬─────────┘
               │                                 │
               └────────────────┬────────────────┘
                                │
                                ▼
               ┌─────────────────────────────────┐
               │ Reciprocal Rank Fusion (RRF)    │
               │ Score = 1/(60+r_bm25)           │
               │       + 1/(60+r_vec)            │
               │ + Freshness status badge        │
               └────────────────┬────────────────┘
                                │
                                ▼
               ┌─────────────────────────────────┐
               │ Ranked Search Results           │
               │ (Used by CatalogTool & Plan 22) │
               └─────────────────────────────────┘
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Inverted Index & BM25 Scoring

- [x] Implement `BM25Index` in `baoclaw-core/src/engine/catalog/search/bm25.rs`:
  - Tokenizer with code identifier splitting (camelCase, snake_case, kebab-case).
  - Term frequency (TF) and inverse document frequency (IDF) calculation.
  - Sub-10ms search query execution.

### Phase 2: Vector Search & Embeddings

- [x] Implement `VectorIndex` in `baoclaw-core/src/engine/catalog/search/vector.rs`:
  - Cosine similarity matching over dense vectors.
  - Modular embedding provider interface (`EmbeddingProvider` trait) supporting local heuristic embeddings and OpenAI embeddings.

### Phase 3: Reciprocal Rank Fusion & Hybrid Pipeline

- [x] Implement `HybridSearchEngine` in `baoclaw-core/src/engine/catalog/search/hybrid.rs`:
  - RRF algorithm merging top-K results from BM25 and Vector indices.
  - Freshness factor boost: prioritize `Green` (fresh) deliverables over stale ones.

### Phase 4: Fleet-Wide Ingestion & Event Updates

- [x] Implement `FleetSearchCoordinator` querying all projects in `ProjectRegistry`.
- [x] Hook into event log append to incrementally re-index updated deliverables without full rebuilds.
- [x] Integrate into `CatalogTool` search action.

### Phase 5: Integration Testing & Verification

- [x] Unit tests for BM25 tokenizer and RRF score calculation.
- [x] Multi-project integration tests: verify finding an auth deliverable using conceptual queries like "token verification middleware".
- [x] Run `cargo check`, `cargo clippy`, and `cargo test`.

---

## 6. Acceptance Criteria

1. **Given** a deliverable with URN `urn:baoclaw:artifact:shared-sdk:jwt_auth.rs` and description "Verifies bearer tokens and validates JWT signatures", **when** searching with query "token validation", **then** the item appears in the top 3 results.
2. **Given** exact identifier search `jwt_auth`, **when** searched, **then** the BM25 component ensures it ranks #1 immediately.
3. **Given** an invalidation event for a deliverable, **when** searched, **then** the search result reflects the updated `Red` (stale) status badge accurately.

---

## 7. Rollout and Rollback

- **Rollout**: Additive enhancement. When embedding providers are not configured, gracefully falls back to pure BM25 search.
- **Rollback**: Set `catalog.search.enabled=false` in `~/.baoclaw/config.json`, reverting to substring filtering in `CatalogTool`.

---

## 8. Implementation Log with Deviations

| Date       | Task                         | Done | Deviation | Rationale                                                           | Follow-up            |
| ---------- | ---------------------------- | ---- | --------- | ------------------------------------------------------------------- | -------------------- |
| 2026-10-07 | Plan Specification           | Yes  | None      | Initial plan definition                                             | Proceed to Task 21.1 |
| 2026-10-12 | Plan 21 Implementation       | Yes  | None      | Full hybrid search engine implemented & verified                    | Ready for Plan 22    |
| 2026-10-12 | Review & Skill Documentation | Yes  | None      | Audited changes, updated team orchestration skill and docs/TEAMS.md | Ready for commit     |

---

## 9. Definition of Done

- BM25 and Vector search engines implemented with RRF fusion.
- Incremental indexing connected to catalog event log.
- Hermetic multi-project integration tests pass in CI.
- Updated `docs/INTERNALS.md`.

---

## See also

- [Plan 16: Cross-Project Asset & Dependency Tracking](2026-10-05-freshness-evolution-16-cross-project-asset-dependency-tracking.md)
- [Plan 17: Live Daemon Internal Cross-Workspace Event Bus & IPC Broadcast](2026-10-07-fleet-evolution-17-cross-workspace-ipc-event-bus.md)
- [Plan 22: Unified Cognitive & Deliverable Search Tool](2026-10-07-runtime-tools-22-unified-search-tool.md)

## Re-baseline (2026-10-11, commits after 8289271)

- **CatalogTool is no longer naive substring filtering**: it has `run_local_action` and `run_cross_project_action`; cross-project search/list goes through `FederatedCatalog::query_all(&CatalogQuery)` (global newest-first merge, URN dedup, then limit; default search limit 20). Hybrid search must plug into BOTH paths and return project-tagged entries (`tagged_entry_json`).
- **Touch-surface fix**: no `federation/bus_listener.rs`. The listener is `FederatedCatalog::spawn_bus_listener()`/`handle_fleet_event()` in `federation/mod.rs`; events are `CatalogEventEnvelope { seq, timestamp, source_project, urn, event }` (`engine/catalog/event_bus.rs`). Engine registration is in `startup.rs::build_engine_registry`.
- **Invalidation**: `handle_fleet_event` clears ALL foreign cached stores. The index needs an equivalent hook: re-index by `envelope.urn`, evict a foreign project's docs on cache clear.
- **Identity**: index keys use the registry-derived project slug (`slug_for_cwd`, `CatalogStore::set_project_slug`). Foreign stores are read-only.
- **Security**: the content ingester reuses the deliverable rel-path boundary guard (`engine/catalog/deliverable.rs`, rejects absolute/parent paths) with the project root; 64KB excerpt cap.
- **Config**: concrete keys `catalog.search.enabled`, `.provider`, `.max_doc_bytes`, typed in Plan 20B. Rollback = `catalog.search.enabled=false`.
- **Dependencies**: Plans 16, 17, 04, 11, 20B only; 20C-E are independent.

### Implementation Log (re-baseline)

| Date       | Change                                    | Done | Notes             |
| ---------- | ----------------------------------------- | ---- | ----------------- |
| 2026-10-11 | Re-baselined against post-Plan-20 commits | Yes  | See section above |

### Open item: `build_engine_registry` wiring (Resolved)

Resolved by attaching `CatalogSearchEngine` directly to `CatalogStore` (`Arc<StdRwLock<Option<Arc<CatalogSearchEngine>>>>`) via `store.set_search_engine(engine)`. Since `CatalogStore` is shared directly via `kit.catalog` into `startup.rs::build_engine_registry` and `CatalogTool`, both the interactive daemon agent loop and headless sub-agent instances receive the search engine without additional plumbing in `build_engine_registry`. Fleet invalidation hooks are wired through `FederatedCatalog::handle_fleet_event` and `CatalogStore::invalidate/revalidate/insert/remove`.

---

## 10. Planned vs As-Built Symbol Reconciliation

| Planned Symbol               | As-Built Symbol / File                                                                    | Status    | Notes                                                                                                    |
| ---------------------------- | ----------------------------------------------------------------------------------------- | --------- | -------------------------------------------------------------------------------------------------------- |
| `federation/bus_listener.rs` | `baoclaw-core/src/engine/catalog/event_bus.rs` & `federation/mod.rs`                      | `RENAMED` | Bus listening integrated into `event_bus.rs` and `FederatedCatalog::handle_fleet_event`                  |
| `HybridSearchEngine`         | `CatalogSearchEngine` in `baoclaw-core/src/engine/catalog/search/mod.rs:29`               | `RENAMED` | Implemented as `CatalogSearchEngine`; no code alias kept — rename mapping documented here                |
| `FleetSearchCoordinator`     | `index_all_fleet_projects` in `baoclaw-core/src/engine/catalog/search/fleet_search.rs:15` | `RENAMED` | Implemented as a free function in `fleet_search.rs`; no code alias kept — rename mapping documented here |

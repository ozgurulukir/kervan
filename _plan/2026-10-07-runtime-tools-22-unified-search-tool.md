# Plan 22: Unified Cognitive & Deliverable Search Tool

> **Scope**: Implement a unified discovery tool (`UnifiedSearchTool`) bridging `MemorySearchTool` (long-term memory, past decisions, episodic incidents) and `CatalogTool` (file assets, architectural deliverables, API specs) into a single, cohesive search surface for LLM agents.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 18 (Auto-Decision Memory Extraction), Plan 19 (Episodic Staleness Cases), Plan 21 (Fleet Hybrid Semantic Search), Step 7 (Core Dual-Persona & Root Anchor)  
> **Blocks**: None (Final cognitive retrieval convergence)

---

## 1. Executive Summary

Today, BaoClaw provides two distinct discovery tools to LLM agents:

1. `MemorySearchTool`: Searches textual memory entries in `memory.jsonl` (facts, preferences, past decisions).
2. `CatalogTool`: Inspects and searches persistent project deliverables and assets in `catalog-events.db`.

This creates a cognitive friction point for LLM agents:

- **Tool Selection Ambiguity**: When an agent needs to answer "Why did we choose SQLite for catalog events and where is the schema?", it doesn't know whether to search `MemorySearchTool` (for past decision discussions) or `CatalogTool` (for the actual schema file or RFC deliverable).
- **Incomplete Context**: Agents often call only one tool, missing vital complementary information (e.g. finding the RFC document but missing the subsequent incident where that RFC was marked stale due to an upstream change).
- **Context Window Inefficiency**: Making two separate tool calls costs extra LLM query loop rounds and consumes context tokens with repetitive tool call overhead.

This plan introduces the **Unified Cognitive & Deliverable Search Tool (`UnifiedSearchTool`)**, serving as the **Home Base Cross-Session Lens Read-Through** mechanism:

- **Single Search Interface**: Registered as `UnifiedSearchTool` with aliases `unified_search` and `omni_search` (no bare `search`; it collides with `ToolSearchTool`).
- **Home Base Lens Read-Through**: Enables the Root Anchor Context (Home Base) to query project-specific decisions, deliverables, and incidents across any registered repository without session switching and without pulling code clutter into the primary assistant context.
- **Cross-Layer Query Execution**: Queries both `MemoryStore` (including Plan 18 decisions and Plan 19 episodic staleness incidents) and `CatalogSearchEngine` (Plan 21 fleet hybrid search) in parallel.
- **Faceted Categorization**: Clearly tags results with typed badges: `[DECISION]`, `[INCIDENT]`, `[DELIVERABLE]`, `[FACT]`, `[PREFERENCE]`.
- **Preserved Cognitive Invariants**: Matches returned from the memory layer automatically receive a recall boost in `MemoryStore`, preventing active memories from decaying.
- **Unified CLI & Gateway Command**: Exposes `baoclaw find <query>` via CLI and `/find` in chat gateways (`/search` is already the conversation-history command).

---

## 2. Goals and Non-goals

### Goals

1. **Unified Surface**: Provide a single tool enabling agents to find both historical cognitive decisions and physical code deliverables in one call.
2. **Parallel Retrieval**: Query memory and deliverable indices concurrently via `tokio::join!` for low-latency response (< 60ms).
3. **Faceted Filtering**: Allow optional filtering via `scope`: `all` (default), `memory`, `deliverable`, `decision`, `incident`.
4. **Decay Boost Preservation**: Automatically call `MemoryStore::record_recall(ids, &DecayConfig)` for retrieved LOCAL memory entries, matching `MemorySearchTool` semantics. Foreign-project memory is read-only (no boost writes).
5. **Clear Citation & Provenance**: Every search hit provides actionable references: URN, file path, version, or memory ID.

### Non-goals

- Deprecating low-level inspection actions in `CatalogTool` (`get`, `why`, `history`, `freshness`); `CatalogTool` remains the specialized tool for provenance graph manipulation, while `UnifiedSearchTool` becomes the primary discovery interface.
- Deprecating raw memory management (`MemoryTool` add/update/delete); `UnifiedSearchTool` is read-only.

---

## 3. Touch Surface & Semantic Grouping

The implementation spans three primary semantic surfaces:

### A. Runtime Tool Implementation (`baoclaw-core/src/tools/builtins/`)

- `unified_search_tool.rs` _(new)_: Tool implementation with parallel query execution, score fusion, and result formatting.
- `mod.rs`: Export `UnifiedSearchTool`.
- `startup.rs::build_engine_registry`: Register `UnifiedSearchTool` (core_tools + `install_tail`).

### B. Daemon Wiring & Memory Integration (`baoclaw-core/`)

- `startup.rs`: Inject `Arc<MemoryStore>`, `Arc<CatalogStore>`, and `Arc<CatalogSearchEngine>` into `UnifiedSearchTool`.
- `engine/memory/store.rs`: Expose lightweight scored search helper supporting category filtering (`decision`, `incident`, `all`).

### C. CLI & Gateway Surfaces (`ts-ipc/` & Gateways)

- `ts-ipc/cli/commands/find.ts` _(new; existing files there: git, index, model, project, session, system, team, tools)_: CLI command `baoclaw find <query> [--scope] [--cross-project]`.
- `gateways/telegram/` & `gateways/web/`: Support `/find <query>` slash command via Gateway SDK.
- `tests/unified_search_tool_tests.rs` _(new)_: Integration tests verifying simultaneous discovery of decisions, incidents, and artifacts.

---

## 4. Architecture & Data Flow

```text
                     ┌────────────────────────────────┐
                     │          Agent Query           │
                     │  "Why did we use SQLite for    │
                     │   catalog and where is schema?"│
                     └───────────────┬────────────────┘
                                     │
                                     ▼
                     ┌────────────────────────────────┐
                     │       UnifiedSearchTool        │
                     │       (action: "search")       │
                     └───────────────┬────────────────┘
                                     │
                   ┌─────────────────┴─────────────────┐
                   │ (tokio::join! parallel execution) │
                   ▼                                   ▼
        ┌─────────────────────┐             ┌─────────────────────┐
        │     MemoryStore     │             │ CatalogSearchEngine │
        │  (Cognitive Layer)  │             │   (Fleet Deliverables)
        └──────────┬──────────┘             └──────────┬──────────┘
                   │                                   │
                   ├─► [DECISION] ADR-0004             ├─► [DELIVERABLE]
                   │   "Chose SQLite append-only log"  │   urn:baoclaw:artifact:…:
                   │                                   │   catalog-events.sql
                   ├─► [INCIDENT]                      │
                   │   "Upstream schema bump broke..." │
                   │                                   │
                   └─────────────────┬─────────────────┘
                                     │
                                     ▼
                     ┌────────────────────────────────┐
                     │ Score Merging & Deduplication  │
                     │ + Memory Recall Boost Applied  │
                     └───────────────┬────────────────┘
                                     │
                                     ▼
                     ┌────────────────────────────────┐
                     │ Formatted Tool Output:         │
                     │ • [DECISION] ADR-0004 (Score 0.92)
                     │ • [DELIVERABLE] schema (Score 0.88)
                     │ • [INCIDENT] Breakage (Score 0.79)
                     └────────────────────────────────┘
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Tool Schema & Input Parameters

- [ ] Implement `UnifiedSearchTool` in `baoclaw-core/src/tools/builtins/unified_search_tool.rs`.
- [ ] Define JSON schema:
  - `query` (string, required): Search query.
  - `scope` (string, optional: `all`, `memory`, `deliverable`, `decision`, `incident`, default: `all`).
  - `cross_project` (boolean, optional, default: `false`).
  - `limit` (integer, optional, default: 5, max: 20).
- [ ] Set `is_read_only = true` and `is_concurrency_safe = true` (concurrency invariant).

### Phase 2: Parallel Search Execution

- [ ] Extract a scored search helper from `memory_search_tool.rs` into `MemoryStore`, then execute it and `CatalogSearchEngine::search` concurrently using `tokio::join!`.
- [ ] Parse and normalize memory results into unified `SearchResultHit` items (`kind: Decision | Incident | Fact | Deliverable`).
- [ ] Call `record_recall` on returned LOCAL memory entries to update recall frequency and timestamp.

### Phase 3: Result Formatting & Snippet Highlighting

- [ ] Build clean markdown output with metadata headers, snippet excerpts, and direct references.
- [ ] Highlight freshness state (`Green` vs `Red`) for deliverable items.

### Phase 4: CLI & Gateway Integration

- [ ] Implement `baoclaw find` command in `ts-ipc/cli/commands/find.ts`.
- [ ] Add `/find` slash command in Gateway SDK.

### Phase 5: Integration Testing & Verification

- [ ] Hermetic tests: assert single query retrieves both an ADR decision and an artifact deliverable.
- [ ] Verify decay boost: assert `recall_count` increments for memory hits.
- [ ] Run `cargo check`, `cargo clippy`, and `cargo test`.

---

## 6. Acceptance Criteria

1. **Given** an ADR decision recorded in `MemoryStore` and a schema deliverable recorded in `CatalogStore`, **when** the agent calls `UnifiedSearchTool` with query "sqlite catalog", **then** both results appear in the returned output.
2. **Given** a query with `scope: "decision"`, **when** executed, **then** only items with `category: "decision"` are returned.
3. **Given** retrieved memory items, **when** the search returns, **then** `MemoryStore` updates their recall counts and timestamps.

---

## 7. Rollout and Rollback

- **Rollout**: Additive tool registration. Both `MemorySearchTool` and `CatalogTool` remain available for backward compatibility.
- **Rollback**: Remove `UnifiedSearchTool` registration in `startup.rs`.

---

## 8. Implementation Log with Deviations

| Date       | Task               | Done | Deviation | Rationale               | Follow-up            |
| ---------- | ------------------ | ---- | --------- | ----------------------- | -------------------- |
| 2026-10-07 | Plan Specification | Yes  | None      | Initial plan definition | Proceed to Task 22.1 |

---

## 9. Definition of Done

- `UnifiedSearchTool` fully implemented with parallel search and decay boosting.
- `baoclaw find` CLI command implemented.
- Hermetic integration tests pass in CI.
- Updated `docs/INTERNALS.md`.

---

## See also

- [Step 7: Core Dual-Persona — Personal Assistant & Engineering Director](2026-10-07-core-dual-persona-assistant-and-director.md)
- [Plan 18: Auto-Decision Memory Extraction from Deliverables](2026-10-07-cognitive-memory-18-auto-decision-extraction.md)
- [Plan 19: Episodic Memory Invalidation & Staleness Cases](2026-10-07-cognitive-memory-19-episodic-staleness-cases.md)
- [Plan 21: Fleet-Wide Hybrid Semantic Deliverable Search](2026-10-07-catalog-search-21-fleet-hybrid-semantic-search.md)

## Re-baseline (2026-10-11, commits after 8289271)

- **Name collisions**: `search` collides with `ToolSearchTool` (`SearchTools`) and the existing `/search` conversation-history command (`searchHistory` RPC, `ts-ipc/search.ts`, `cli.ts`, `commandBridge.ts`). Use `UnifiedSearchTool` with aliases `unified_search`/`omni_search`; the user command becomes `/find` (or a `--scope` flag on `/search`). Verify `ts-ipc/cli/commands/` contents before naming files.
- **Registration**: tools register in `startup.rs::build_engine_registry` (core_tools + `install_tail`), not `registry.rs`.
- **Memory**: `MemoryStore::search_with_category` does not exist; search logic lives in `memory_search_tool.rs`. Extract an explicit scored-search helper into the store. Recall boost is `record_recall(ids, &DecayConfig)`, not `boost_on_recall`; use the typed decay config after Plan 20B.
- **Cross-project memory**: memory is single-writer (daemon's shared store). Foreign project reads are read-only: NO recall-boost writes to foreign `memory.jsonl`. Reuse `ProjectRegistry` + `FederatedCatalog` + `MemoryStore::load_with_path` as `TeamTool::resolve_target_project` does.
- **Headless safety**: override `is_read_only()`/`is_concurrency_safe()` to `true`; do not add it to `SUBAGENT_EXCLUDED_TOOLS`.

### Implementation Log (re-baseline)

| Date       | Change                                    | Done | Notes                                                                                                                                                                                                                                                                                                         |
| ---------- | ----------------------------------------- | ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 2026-10-11 | Re-baselined against post-Plan-20 commits | Yes  | See section above                                                                                                                                                                                                                                                                                             |
| 2026-10-12 | Plan 22 implementation                    | Yes  | Implemented `UnifiedSearchTool` (`unified_search_tool.rs`, `unified_search_types.rs`, `engine/memory/search.rs`), wired in `startup.rs` and `scm_unified_search`, added `unifiedSearch` IPC RPC and `/find` in CLI and Gateway SDK, verified with hermetic integration tests (`unified_search_tool_tests.rs`) |

### Wiring & Open Items: Resolved

`UnifiedSearchTool` is wired into `startup.rs::build_engine_registry` (receiving `memory_store`, `catalog_store`, `project_registry`), and into daemon RPC via `ClientMethod::UnifiedSearch` in `router.rs` and `shared_client/catalog.rs`. Headless kit consumers (sub-agents, cron, teams) share the identical registry with `is_read_only = true` and `is_concurrency_safe = true`.

---

## 10. Planned vs As-Built Symbol Reconciliation

| Planned Symbol    | As-Built Symbol / File                                                              | Status    | Notes                                                                                         |
| ----------------- | ----------------------------------------------------------------------------------- | --------- | --------------------------------------------------------------------------------------------- |
| `SearchResultHit` | `UnifiedSearchHit` in `baoclaw-core/src/tools/builtins/unified_search_types.rs:180` | `RENAMED` | Implemented as `UnifiedSearchHit`; aliased via `pub type SearchResultHit = UnifiedSearchHit;` |

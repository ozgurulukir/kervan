# Plan 3: Ecosystem Catalog Layers & Cockpit Tooling

> **Scope:** Pluggable ecosystem adapters (Artifacts, Skills, Prompts, Plugins, Memory), CLI management, Gateway slash commands, and Cockpit UX.  
> **Target Date:** 2026-09-12  
> **Status:** Completed

---

## 1. Executive Summary

The central catalog must not be an isolated subsystem for team deliverables alone; it must serve as the **Single Source of Truth (SSOT)** for all discoverable, executable, and persistent assets across BaoClaw.

This plan implements:

1. **The `IndexLayer` Trait**: A clean, modular interface that each subsystem implements to register, scan, and inspect items in the catalog.
2. **Five Ecosystem Adapters**:
   - **Artifacts**: Team deliverables, audit reports, generated code packages, and `.latest` symlink pointer resolution.
   - **Skills**: Built-in and user-defined skills (`SKILL.md`), exposed tools, trigger phrases, and read-only flags.
   - **Prompt DB & DAGs**: Pre-registered workflows (`dag_registry.json`), system prompts, personas, and version hashes.
   - **Plugins & MCP**: Registered MCP servers, external tools, socket connection health states.
   - **Memory**: Long-term memory archives, semantic memory blocks, cross-project memory tags, and decay tracking.
3. **CLI, Cockpit & Gateway Tooling**: Visual listing, deep provenance inspection (`bao-team catalog inspect`), garbage collection (`bao-team catalog prune`), and gateway slash command (`/catalog`).

---

## 2. File Structure & Target Architecture

```
baoclaw-core/src/engine/catalog/layers/
├── mod.rs                  # IndexLayer trait and layer registry
├── artifacts.rs            # ArtifactLayer (deliverables & symlinks)
├── skills.rs               # SkillLayer (bridges discovery/skills.rs)
├── prompts.rs              # PromptDagLayer (bridges dag_registry.json & templates)
├── plugins.rs              # PluginMcpLayer (bridges discovery/mcp_config.rs)
└── memory.rs               # MemoryLayer (bridges engine/memory/store.rs)

baoclaw-core/src/bin/bao-team.rs # CLI commands: catalog list, inspect, prune, sync
ts-ipc/gateway/slash.ts     # Gateway slash command handler (/catalog)
```

---

## 3. The `IndexLayer` Trait

```rust
#[async_trait::async_trait]
pub trait IndexLayer: Send + Sync {
    /// Returns the category handled by this layer
    fn category(&self) -> IndexCategory;

    /// Scan and discover items in the project workspace or user home.
    /// Supports incremental mtime caching to avoid re-hashing unchanged files.
    async fn scan(&self, project_root: &Path) -> Result<Vec<IndexEntry>, CatalogError>;

    /// Evaluate freshness of an entry managed by this layer
    async fn check_freshness(
        &self,
        entry: &IndexEntry,
        project_root: &Path,
    ) -> FreshnessStatus;

    /// Clean up or prune orphaned resources
    async fn prune(&self, entry: &IndexEntry, project_root: &Path) -> Result<(), CatalogError>;
}
```

---

## 4. Implementation Tasks

### Task 3.1: Define `IndexLayer` Trait & Layer Coordinator

- [x] Create `baoclaw-core/src/engine/catalog/layers/mod.rs`.
- [x] Define the `IndexLayer` trait and `LayerRegistry`.
- [x] Implement `CatalogStore::register_layer(Arc<dyn IndexLayer>)`.
- [x] Implement `CatalogStore::sync_all(project_root: &Path)`: runs parallel scan across all registered layers with incremental mtime-gated hashing and synchronizes `.baoclaw/catalog.jsonl`.

### Task 3.2: ArtifactLayer Implementation

- [x] Create `baoclaw-core/src/engine/catalog/layers/artifacts.rs`.
- [x] Wire deliverable registration directly to `TeamExecutor`.
- [x] Implement automatic retention and pruning:
  - Keep last $N$ historical runs per workflow (configurable, default: 10).
  - Automatically remove orphaned `.latest` dangling symlinks.

### Task 3.3: SkillLayer Bridge

- [x] Create `baoclaw-core/src/engine/catalog/layers/skills.rs`.
- [x] Bridge with `baoclaw-core/src/discovery/skills.rs`:
  - Scan `~/.gemini/antigravity-cli/skills/`, `.baoclaw/skills/`, and repo skills.
  - Compute content SHA-256 for each `SKILL.md`.
  - Extract metadata: skill name, description, parameters, tools declared.
  - Invalidation trigger: Hash mismatch on `SKILL.md` triggers reload.

### Task 3.4: Prompt & DAG Template Layer

- [x] Create `baoclaw-core/src/engine/catalog/layers/prompts.rs`.
- [x] Index entries from `dag_registry.json` and `templates/`:
  - Register intent triggers, estimated costs, agent wave structure.
  - Invalidation trigger: Template JSON edit or parameter schema changes.

### Task 3.5: Plugin & MCP Layer

- [x] Create `baoclaw-core/src/engine/catalog/layers/plugins.rs`.
- [x] Bridge with `baoclaw-core/src/discovery/mcp_config.rs`:
  - Register declared MCP servers (`gitnexus`, filesystem, fetch, etc.).
  - Check liveness/health status; mark catalog entries `Unhealthy` if binary missing or connection fails.

### Task 3.6: Memory Layer Bridge

- [x] Create `baoclaw-core/src/engine/catalog/layers/memory.rs`.
- [x] Connect with `baoclaw-core/src/engine/memory/`:
  - Index long-term memory records (`memory.jsonl`) by project namespace.
  - Track freshness using existing `engine/memory/decay.rs` curve.

### Task 3.7: CLI, Cockpit & Gateway Interface

- [x] In `baoclaw-core/src/bin/bao-team.rs`, add commands:
  - `bao-team catalog list [--category <cat>] [--stale-only]`:
    Displays formatted terminal table with status badges (🟢 Fresh, 🟡 Expired, 🔴 Stale).
  - `bao-team catalog inspect <urn|path>`:
    Outputs detailed JSON/YAML showing Git commit, generation model, upstream dependencies, and size.
  - `bao-team catalog prune [--keep <N>] [--older-than <duration>] [--dry-run]`:
    Deletes older historical deliverables and compacts `catalog.jsonl`.
  - `bao-team catalog sync`:
    Forces an incremental or full scan of all skills, prompts, plugins, and memory.
- [x] In Cockpit (`CockpitRenderer`), display catalog updates live whenever a sub-agent saves an artifact.
- [x] In `ts-ipc/gateway/commandBridge.ts`, register `/catalog` command for Telegram, Feishu, Web, and WhatsApp gateways to list and query registered artifacts directly from chat.

---

## 5. Verification & Testing

1. **Layer Scan & Invalidation Tests**:
   - Test `SkillLayer` detects newly added `SKILL.md` and flags modified skills as stale.
   - Test `PluginLayer` accurately reflects active vs inactive MCP servers.
2. **CLI Inspection Test**:
   - Generate audit deliverables with `bao-team run`.
   - Run `bao-team catalog list` and `bao-team catalog inspect` to verify output fields, formatting, and exit codes.
3. **Prune Test**:
   - Generate mock artifact runs; verify `prune_directory` and `compact` retain specified runs and remove missing records.
4. **Formatting & Compilation Gate**:
   - `cargo clippy --all-targets --all-features -- -D warnings` (passed, 0 warnings).
   - `cargo fmt --check` (passed).
   - `cargo test --bin bao-team` (passed 17/17).
   - `npm run typecheck` & `npm run test` (passed across all workspaces).

---

## 6. Execution Log

- **2026-09-12**:
  - Implemented `IndexLayer` trait and `LayerRegistry` in `baoclaw-core/src/engine/catalog/layers/mod.rs`.
  - Created five ecosystem adapters in `baoclaw-core/src/engine/catalog/layers/`:
    - `artifacts.rs`: Deliverables, symlink resolution, and directory retention pruning (`prune_directory`).
    - `skills.rs`: Skills indexing via `discovery::skills`, content SHA-256 and freshness check.
    - `prompts.rs`: Multi-agent DAG templates from `dag_registry.json` and standalone `.json`.
    - `plugins.rs`: MCP servers and extensions discovery with secure metadata sanitization.
    - `memory.rs`: Long-term memory stores (`memory.jsonl`), tallying facts, preferences, and decisions.
  - Extended `CatalogStore` with `register_layer` (idempotent), `sync_all`, and `sync_category`.
  - Updated `bao-team` CLI with `list` status badges (🟢 Fresh, 🟡 Expired, 🔴 Stale, ⚪ Missing), `--stale-only` filter, `sync`, and `prune` with `--older-than <duration>`.
  - Registered `/catalog` slash command in Gateway SDK (`ts-ipc/gateway/commandBridge.ts`) supporting `list`, `status`, `inspect`, and `search <query>` with unit tests in `commandBridge.test.ts`.
  - Review & Refinements:
    - Partitioned historical run files from `.latest` symlinks in `ArtifactLayer::prune_directory` so symlinks never consume historical retention slots.
    - Implemented `ArtifactRetention.max_age_days` enforcement with duration string parser (`7d`, `2w`, `24h`) in `bao-team catalog prune --older-than`.
    - Restricted `bao-team catalog prune` catalog compaction to `Artifact` category entries to prevent non-deliverable asset eviction.
    - Added URN deduplication guards to `PromptDagLayer::scan` and `PluginMcpLayer::scan`.
    - Replaced deprecated `std::env::home_dir()` in `MemoryLayer` with non-deprecated `std::env::var_os("HOME")` and added `with_home_dir` for hermetic testing.
    - Added system PATH command lookup to `PluginMcpLayer::check_freshness` for MCP binary verification.
  - Documented ecosystem layers and commands in `docs/INTERNALS.md` and `docs/TEAMS.md`.

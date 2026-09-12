# Plan 3: Ecosystem Catalog Layers & Cockpit Tooling

> **Scope:** Pluggable ecosystem adapters (Artifacts, Skills, Prompts, Plugins, Memory), CLI management, Gateway slash commands, and Cockpit UX.  
> **Target Date:** 2026-09-12  
> **Status:** Ready for Implementation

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

- [ ] Create `baoclaw-core/src/engine/catalog/layers/mod.rs`.
- [ ] Define the `IndexLayer` trait and `LayerRegistry`.
- [ ] Implement `CatalogStore::register_layer(Arc<dyn IndexLayer>)`.
- [ ] Implement `CatalogStore::sync_all(project_root: &Path)`: runs parallel scan across all registered layers with incremental mtime-gated hashing and synchronizes `.baoclaw/catalog.jsonl`.

### Task 3.2: ArtifactLayer Implementation

- [ ] Create `baoclaw-core/src/engine/catalog/layers/artifacts.rs`.
- [ ] Wire deliverable registration directly to `TeamExecutor`.
- [ ] Implement automatic retention and pruning:
  - Keep last $N$ historical runs per workflow (configurable, default: 10).
  - Automatically remove orphaned `.latest` dangling symlinks.

### Task 3.3: SkillLayer Bridge

- [ ] Create `baoclaw-core/src/engine/catalog/layers/skills.rs`.
- [ ] Bridge with `baoclaw-core/src/discovery/skills.rs`:
  - Scan `~/.gemini/antigravity-cli/skills/`, `.baoclaw/skills/`, and repo skills.
  - Compute content SHA-256 for each `SKILL.md`.
  - Extract metadata: skill name, description, parameters, tools declared.
  - Invalidation trigger: Hash mismatch on `SKILL.md` triggers reload.

### Task 3.4: Prompt & DAG Template Layer

- [ ] Create `baoclaw-core/src/engine/catalog/layers/prompts.rs`.
- [ ] Index entries from `dag_registry.json` and `templates/`:
  - Register intent triggers, estimated costs, agent wave structure.
  - Invalidation trigger: Template JSON edit or parameter schema changes.

### Task 3.5: Plugin & MCP Layer

- [ ] Create `baoclaw-core/src/engine/catalog/layers/plugins.rs`.
- [ ] Bridge with `baoclaw-core/src/discovery/mcp_config.rs`:
  - Register declared MCP servers (`gitnexus`, filesystem, fetch, etc.).
  - Check liveness/health status; mark catalog entries `Unhealthy` if binary missing or connection fails.

### Task 3.6: Memory Layer Bridge

- [ ] Create `baoclaw-core/src/engine/catalog/layers/memory.rs`.
- [ ] Connect with `baoclaw-core/src/engine/memory/`:
  - Index long-term memory records (`memory.jsonl`) by project namespace.
  - Track freshness using existing `engine/memory/decay.rs` curve.

### Task 3.7: CLI, Cockpit & Gateway Interface

- [ ] In `baoclaw-core/src/bin/bao-team.rs`, add commands:
  - `bao-team catalog list [--category <cat>] [--stale-only]`:
    Displays formatted terminal table with status badges (🟢 Fresh, 🟡 Expired, 🔴 Stale).
  - `bao-team catalog inspect <urn|path>`:
    Outputs detailed JSON/YAML showing Git commit, generation model, upstream dependencies, and size.
  - `bao-team catalog prune [--keep <N>] [--older-than <duration>] [--dry-run]`:
    Deletes older historical deliverables and compacts `catalog.jsonl`.
  - `bao-team catalog sync`:
    Forces an incremental or full scan of all skills, prompts, plugins, and memory.
- [ ] In Cockpit (`CockpitRenderer`), display catalog updates live whenever a sub-agent saves an artifact.
- [ ] In `ts-ipc/gateway/slash.ts`, register `/catalog` command for Telegram, Feishu, and Web gateways to list and query registered artifacts directly from chat.

---

## 5. Verification & Testing

1. **Layer Scan & Invalidation Tests**:
   - Test `SkillLayer` detects newly added `SKILL.md` and flags modified skills as stale.
   - Test `PluginLayer` accurately reflects active vs inactive MCP servers.
2. **CLI Inspection Test**:
   - Generate audit deliverables with `bao-team run`.
   - Run `bao-team catalog list` and `bao-team catalog inspect` to verify output fields, formatting, and exit codes.
3. **Prune Test**:
   - Generate 5 mock artifact runs; run `bao-team catalog prune --keep 2`; assert that exactly 2 historical files + symlink remain and catalog index is compacted.
4. **Formatting & Compilation Gate**:
   - `cargo clippy --all-targets --all-features -- -D warnings`
   - `cargo fmt --check`
   - `cargo test --bin bao-team`

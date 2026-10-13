# Plan 08A: Object Sessions & Sub-Agent Lifecycle Persistence

> **Target:** `baoclaw-core` (`engine/team/mod.rs`, `engine/team/executor.rs`, `engine/session_persistence.rs`, `engine/shared_session.rs`, `shared_client/session.rs`)  
> **Status:** Completed  
> **Prerequisites:** Plan 07D (Bao-Team Cockpit & Gateway SDK) (Completed)  
> **Hermetic Test Scope:** `cargo test --lib engine::team` and `cargo test --bin baoclaw-core`

---

## 1. Objective

1. Upgrade `SubAgent` from a stateless/ephemeral execution task into a **first-class Session Owner** by attaching a deterministic `session_id` (`team-{team_id}-{agent_id}`).
2. Wire `TranscriptWriter` and `QueryEngineConfig` in `executor.rs` to persist sub-agent execution trajectories (prompts, tool calls, tool results, tokens, cost) to `~/.baoclaw/sessions/team-{team_id}-{agent_id}.jsonl`.
3. Implement **Namespace Isolation** in `SessionRegistryIndex` (`session_type: "user" | "team_agent" | "home"`) so ephemeral agent sessions never clutter user-facing `/session list` outputs.
4. Enforce **Memory Isolation & Anti-Tamper Policy**: Sub-agents inherit project Long-Term Memory as read-only; mutating `MemoryTool` is filtered out from sub-agent toolsets to protect single-writer integrity (`memory.jsonl`).
5. Support granular post-mortem auditability and single-agent inspectability/attach without breaking concurrency or introducing lock contention across parallel workers.

---

## 2. Deliverables & Changes

### 2.1 SubAgent Session Model (`baoclaw-core/src/engine/team/mod.rs`)

Add `session_id` to `SubAgent`:

```rust
pub struct SubAgent {
    pub id: String,
    pub role: Option<String>,
    pub prompt: String,
    pub tools: Option<Vec<String>>,
    pub dependencies: Vec<String>,
    pub status: AgentStatus,
    /// First-class unique session identifier: team-{team_id}-{agent_id}
    pub session_id: Option<String>,
}
```

Add helper methods:

- `SubAgent::with_session_id(mut self, session_id: String) -> Self`
- `AgentTeam::bind_agent_sessions(&mut self)` to deterministically assign `team-{team_id}-{agent_id}` to all nodes.

### 2.2 Transcript & Engine Wiring (`baoclaw-core/src/engine/team/executor.rs`)

In `execute_single_agent`:

1. Resolve deterministic `session_id`:
   ```rust
   let session_id = agent.session_id.clone().unwrap_or_else(|| {
       format!("team-{}-{}", team_id, agent.id)
   });
   ```
2. Pass `session_id: Some(session_id.clone())` into `QueryEngineConfig`.
3. Filter out mutating `MemoryTool` from sub-agents:
   ```rust
   let filtered_tools = kit.tool_registry.resolve_without(&[
       "TeamTool", "AgentTool", "ToolSearchTool", "MemoryTool", "EvolveTool"
   ]);
   ```
   _Rationale:_ Alt ajanlar bulgularını `SharedState` (Blackboard) üzerinden iletir; global `memory.jsonl` tekil yazıcı kuralı korunur.
4. Record per-agent execution events to `~/.baoclaw/sessions/{session_id}.jsonl` via `TranscriptWriter`.

### 2.3 Session Registry Namespacing (`baoclaw-core/src/engine/session_persistence.rs`)

Add `session_type` to `RegistryEntry`:

```rust
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionType {
    User,
    TeamAgent,
    Home,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub session_id: String,
    pub cwd: String,
    pub created_at: String,
    pub last_active: String,
    #[serde(default = "default_session_type")]
    pub session_type: SessionType,
    pub parent_id: Option<String>,
}
```

Update `list_sessions`:

- By default, return only `SessionType::User` and `SessionType::Home`.
- Add `list_team_agent_sessions(team_id: &str)` to list sub-agents belonging to a specific team.

### 2.4 Lifecycle & Retention Policy

- Add team completion hook in `executor.rs`: When a team completes or aborts, its agent sessions are tagged with terminal timestamps.
- Pruning helper: When teams are archived, associated `team_agent` sessions are archived together, preventing orphaned disk sprawl.

---

## 3. Hermetic Tests

1. `test_subagent_session_id_assignment`: Validates that `bind_agent_sessions` assigns deterministic IDs matching `team-{team_id}-{agent_id}`.
2. `test_execute_single_agent_writes_scoped_transcript`: Executes a sub-agent in a mock tempdir and verifies `~/.baoclaw/sessions/team-{team_id}-{agent_id}.jsonl` contains prompt, tool call, and terminal events.
3. `test_registry_namespacing_filters_team_agents`: Verifies that `list_sessions()` excludes `SessionType::TeamAgent` while `list_team_agent_sessions(team_id)` returns them.
4. `test_subagent_toolset_excludes_memory_and_evolve`: Verifies `MemoryTool` and `EvolveTool` are excluded from sub-agent toolsets.

---

## 4. Verification Gate

```bash
cargo check --manifest-path baoclaw-core/Cargo.toml
cargo clippy --manifest-path baoclaw-core/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path baoclaw-core/Cargo.toml --lib engine::team
cargo test --manifest-path baoclaw-core/Cargo.toml --lib engine::session_persistence
npm run typecheck
```

---

## 5. Execution & Verification Log

- **Status:** Completed
- **Changes Applied:**
  - `baoclaw-core/src/engine/team/types.rs`: Added `session_id: Option<String>`, `with_session_id`, `add_agent` auto-binding, `bind_agent_sessions`, and unit test `test_subagent_session_id_assignment`.
  - `baoclaw-core/src/engine/team/mod.rs`: Re-exported `SubAgent`.
  - `baoclaw-core/src/engine/kit.rs`: Added `pub sessions_dir: Option<PathBuf>` to `HeadlessEngineKit`.
  - `baoclaw-core/src/engine/query_engine.rs`: Added `pub sessions_dir: Option<PathBuf>` to `QueryEngineConfig` and `QueryLoopConfig`, passed `sessions_dir` into loop configuration.
  - `baoclaw-core/src/engine/query_loop.rs`: Updated `TranscriptWriter::open` to check `config.sessions_dir` before defaulting.
  - `baoclaw-core/src/engine/failover.rs`: Preserved `sessions_dir` in fallback config cloning.
  - `baoclaw-core/src/engine/shared_session.rs`: Updated `persist_session` to preserve `session_type` and `parent_id`, and `list_persisted_sessions` to call `index.list_sessions()`.
  - `baoclaw-core/src/engine/session_persistence.rs`: Added `SessionType` enum (`User`, `TeamAgent`, `Home`), `session_type` and `parent_id` to `RegistryEntry` and `PersistedSession`, added `list_sessions` (filtering out `TeamAgent`), `list_all_sessions`, `list_team_agent_sessions`, `upsert_registry_entry_with_type`, `archive_team_sessions`, `archive_team_sessions_async`, improved `archive_stale_sessions` to support transcript-only and ghost registry entries, and unit tests `test_registry_namespacing_filters_team_agents`, `test_archive_team_sessions`, `test_archive_stale_with_transcript_only_and_ghost_entries`.
  - `baoclaw-core/src/engine/team/executor.rs`: Configured `SUBAGENT_EXCLUDED_TOOLS` (`TeamTool`, `AgentTool`, `ToolSearchTool`, `MemoryTool`, `EvolveTool`), wired execution flows with deterministic session IDs and anti-tamper tool exclusion, added message synchronization and sub-agent session state snapshot persistence (`PersistedSession`) on completion/failure for post-mortem auditability, added registry entry tagging upon team completion, and unit tests `test_subagent_toolset_excludes_memory_and_evolve`, `test_execute_single_agent_writes_scoped_transcript`.
- **Verification Results:**
  - `cargo check --manifest-path baoclaw-core/Cargo.toml`: PASSED
  - `cargo test --manifest-path baoclaw-core/Cargo.toml --lib engine::team`: PASSED (89/89 tests)
  - `cargo test --manifest-path baoclaw-core/Cargo.toml --lib engine::session_persistence`: PASSED (24/24 tests)
  - `cargo test --manifest-path baoclaw-core/Cargo.toml --lib`: PASSED (1,149/1,149 tests)
  - `cargo test --manifest-path baoclaw-core/Cargo.toml --bin baoclaw-core`: PASSED (9/9 tests)
  - `cargo clippy --manifest-path baoclaw-core/Cargo.toml --all-targets --all-features -- -D warnings`: PASSED (0 warnings)
  - `cargo fmt --check --manifest-path baoclaw-core/Cargo.toml`: PASSED
  - `npm run typecheck`: PASSED
  - `npm test`: PASSED (100% across all workspaces)

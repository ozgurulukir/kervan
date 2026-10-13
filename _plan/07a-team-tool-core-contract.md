# Plan 07A: TeamTool Core Engine & Model Contract (Drop Legacy AgentTool)

> **Target:** `baoclaw-core` (`config.rs`, `tools/builtins/team_tool.rs`, `tools/builtins/mod.rs`, `engine/team/executor.rs`, `startup.rs`, `main.rs`)  
> **Status:** Completed  
> **Hermetic Test Scope:** `cargo test --lib tools::builtins::team_tool` and `cargo test --bin baoclaw-core`

---

## 1. Objective

1. Expose `engine::team::TeamExecutor` as the unified first-class tool (`TeamTool`) to `baoclaw-core`.
2. **Drop the legacy hardcoded sub-agent implementation (`agent_tool.rs`)**:
   - Replace the naive hardcoded prompt (`"You are a sub-agent with full tool access..."`) with dynamic, role-aware system prompts in `TeamExecutor`.
   - Delete `baoclaw-core/src/tools/builtins/agent_tool.rs` (wire-or-remove convention).
   - Alias `AgentTool` and `Agent` to `TeamTool` so single-agent delegations automatically run through `TeamExecutor` without backward incompatibility.
3. Enable models to instantiate parallel, sequence, or custom DAG teams with strict budget controls, turn limits, and anti-forkbomb isolation.

---

## 2. Deliverables & Changes

### 2.1 Configuration (`baoclaw-core/src/config.rs`)

Add `TeamsConfig` to `BaoclawConfig`:

- `enabled`: bool (default: true)
- `max_subagents_per_team`: usize (default: 8)
- `max_total_budget_usd`: f64 (default: 2.0)
- `default_turn_limit`: u32 (default: 10)
- `step_by_step_default`: bool (default: false)

### 2.2 `TeamTool` Implementation (`baoclaw-core/src/tools/builtins/team_tool.rs`)

- **Struct:**
  ```rust
  pub struct TeamTool {
      api_client: Arc<UnifiedClient>,
      tools: ToolSource,
      kit: HeadlessEngineKit,
      config: TeamsConfig,
  }
  ```
- **Name & Aliases:**
  - `name()`: `"TeamTool"`
  - `aliases()`: `vec!["Team", "AgentTool", "Agent"]` (drops legacy `AgentTool` while maintaining zero breaking changes for existing prompts).
- **Anti-Forkbomb Guarantee:**
  When sub-agents inside a team snapshot available tools:
  `self.tools.resolve_without(&["TeamTool", "AgentTool", "ToolSearchTool"])`.
- **JSON Input Schema:**
  - `mode`: `"parallel" | "sequence" | "dag"` (default: `"parallel"`)
  - `task`: string (required)
  - `prompt`: optional string (fallback for legacy single-agent calls like `AgentTool {"prompt": "..."}`)
  - `template`: optional string (`"software_audit"`, `"refactor_analysis"`)
  - `agents`: optional array of sub-agent definitions:
    - `id`: string (e.g. `"sec_auditor"`)
    - `role`: string (e.g. `"Security Auditor"`)
    - `prompt`: string
    - `dependencies`: array of strings
    - `allowed_tools`: optional array of string names
    - `max_turns`: optional integer
  - `count`: optional integer (for parallel mode workers)
  - `max_turns`: optional integer
- **Output Contract:**
  Structured Markdown/JSON containing:
  - Team ID, status, duration, total tokens, total cost ($).
  - Per-agent status and result summaries.
  - Final `SharedState` key-values.

### 2.3 Role-Aware Sub-Agent Prompting in `engine/team/executor.rs`

- Dynamic role awareness and team task context injected in `execute_agent`:
  ```rust
  let role_label = role.unwrap_or_else(|| agent_id.clone());
  let task_header = match team_task {
      Some(ref t) if !t.is_empty() => format!("\nOverall Team Task: {}\n", t),
      _ => String::new(),
  };
  let custom_system_prompt = format!(
      "You are a specialized sub-agent ({}) working as part of an autonomous team.{}Your Role: {}\n\
       Complete your assigned task thoroughly. Use available tools as needed.\n\
       Report your findings and results clearly.",
      role_label, task_header, role_label
  );
  ```

### 2.4 Cleanup & Tail Registration

- Deleted `baoclaw-core/src/tools/builtins/agent_tool.rs`.
- Updated `baoclaw-core/src/tools/builtins/mod.rs` to export `team_tool::TeamTool`.
- Updated `baoclaw-core/src/startup.rs` and `baoclaw-core/src/main.rs`:
  Registered `TeamTool` with live `teams_config` in `registry.install_tail()` in place of the old `AgentTool`.
- Updated tests in `baoclaw-core/src/tools/registry.rs` to reference `TeamTool`.

---

## 3. Hermetic Tests

Unit tests in `team_tool.rs`:

1. `test_team_tool_schema_and_aliases`: Validates JSON schema structure, required fields, and aliases (`Team`, `AgentTool`, `Agent`).
2. `test_team_tool_validation`: Rejects empty task, invalid mode, exceeding max subagents, or disabled configuration.
3. `test_team_tool_anti_forkbomb_filter`: Verifies resolved tools exclude `TeamTool`, `AgentTool`, and `ToolSearchTool`.
4. `test_apply_template_software_audit`: Verifies template generation creates 4 agents in DAG mode with proper dependencies.

---

## 4. Verification Gate

- `cargo fmt --check --manifest-path baoclaw-core/Cargo.toml` (clean)
- `cargo clippy --all-targets --all-features -- -D warnings` (clean)
- `cargo test --lib` (1130 passed)
- `cargo test --bin baoclaw-core` (8 passed)
- `cargo test --bin bao-team` (11 passed)
- `npm run typecheck` (all workspaces clean)
- `npm run test` (all workspaces passed)

---

## 5. Implementation Log

- **2026-09-11**:
  - Implemented `TeamsConfig` with serde defaults and unit tests in `config.rs`.
  - Created `TeamTool` in `tools/builtins/team_tool.rs` with `parallel`, `sequence`, and `dag` execution support, template loading, and anti-forkbomb resolution.
  - Wire `TeamsConfig` directly into `TeamTool`, `startup.rs::build_engine_registry`, and `main.rs`.
  - Replaced naive prompt in `executor.rs` with dynamic role/task context.
  - Removed `agent_tool.rs` and updated registry assertions.
  - Verified all gates, tests, formatting, and clippy passes.

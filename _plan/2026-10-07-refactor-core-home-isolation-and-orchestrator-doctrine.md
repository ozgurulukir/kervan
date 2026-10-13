# Architectural Refactoring Plan: Core Home Base Isolation & Strict Orchestrator Doctrine

> **Scope**: Decouple `baoclaw-core` Home Base from the raw user home directory (`$HOME`), establish an isolated scratch workspace (`~/.baoclaw/workspace/`), enforce role-based tool scoping between Orchestrator (Home HQ) and Worker (Project) sessions, introduce fail-fast project targeting guards in `TeamTool`, and harden the Engineering Director system prompt doctrine.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Classification**: Architectural Refactoring (Unnumbered)  
> **Blocks**: Plan 20 (Ephemeral Git Worktrees), Autonomous Fleet Dispatch

---

## 1. Executive Summary

BaoClaw's foundational doctrine establishes that the **Core engine (`baoclaw-core`) is an Engineering Director and Orchestrator**, not a direct code worker. The Core's purpose is conversational interaction, intent triage, cognitive memory maintenance, fleet awareness, and delegating execution to specialized sub-agents or multi-agent teams (`bao-team`).

However, an architectural audit of `baoclaw-core` revealed that when running as a background daemon (via systemd or launchd), the Home Base session (`session_id: "home"`) is bound directly to the user's raw home directory (`$HOME` / `/home/user`). Furthermore, the Home Agent is provisioned with raw code-editing tools (`FileWriteTool`, `FileEditTool`, `BashTool`), creating critical architectural risks:

1. **User Home Directory Pollution**: Temporary test scripts, build outputs, and scratch files written by the Home Agent land directly in `/home/user`.
2. **Git & Dotfiles Hazard**: Executing Git commands in `$HOME` can mutate user dotfiles bare repositories or fail with `not a git repository`.
3. **Doctrine Bypass ("Lazy LLM Path")**: Equipped with direct bash and write tools, LLMs often bypass delegation and execute tasks directly in `$HOME` rather than dispatching a team to the appropriate project workspace.
4. **Ambiguous Dispatch Fallback**: If `TeamTool` is invoked from Home Base without a `project` parameter, it falls back to `$HOME` (`caller_cwd`), resulting in execution failure.

This refactoring plan resolves these defects across **4 architectural layers**.

---

## 2. Goals and Non-goals

### Goals

1. **Layer 1: CWD & Workspace Isolation**:
   - Bind Home Base (`session_id: "home"`) to `~/.baoclaw/workspace/` (or `~/.baoclaw/scratch/`) instead of `$HOME`.
   - Automatically initialize the scratch workspace on daemon startup with a strict `.gitignore`.
2. **Layer 2: Role-Based Tool Scoping (Orchestrator vs Worker)**:
   - Restrict or jail file modification tools (`FileWriteTool`, `FileEditTool`, `NotebookEditTool`) in Home Base to the scratch workspace.
   - Promote primary Orchestrator tools: `ProjectTool`, `TeamTool`, `CatalogTool`, `MemoryTool`, `MemorySearchTool`, `CronTool`, `TaskTool`, and `WebSearchTool`.
3. **Layer 3: `TeamTool` Fail-Fast Guard (Mandatory Project Targeting)**:
   - When invoked from Home Base (`session_id: "home"` or scratch CWD) without an explicit `project`:
     - If exactly 1 project is registered in `ProjectRegistry`, automatically target it with an informational notice.
     - If 0 or >1 projects are registered, fail fast with an actionable error instructing the model to discover projects via `ProjectTool` and specify `project: "<name>"`.
4. **Layer 4: System Prompt Doctrine Hardening**:
   - Update `build_home_orchestrator_prompt()` in `startup.rs` with strict delegation rules, prohibition of direct code authoring in Home HQ, and step-by-step project discovery guidelines.
5. **Hermetic Test Suite**:
   - Comprehensive unit and integration tests verifying home workspace creation, tool scoping, fail-fast `TeamTool` dispatch, and single-project auto-resolution.

### Non-goals

- Modifying project-level worker sessions (which remain bound to their respective repository directories).
- Changing the underlying IPC wire protocol or JSON-RPC message schemas.
- Deprecating standalone CLI sessions when invoked directly inside a project directory (e.g. `cd my-project && baoclaw`).

---

## 3. Architecture & Four-Layer Design

```
┌────────────────────────────────────────────────────────────────────────┐
│                   Home Base (Command HQ: session_id = "home")          │
│                      CWD: ~/.baoclaw/workspace/                        │
│                                                                        │
│   [Orchestrator Tools]:                                                │
│   • ProjectTool (Fleet discovery & registration)                       │
│   • TeamTool (Sub-agent & DAG dispatch with project guard)             │
│   • CatalogTool & MemoryTool (Lineage, decisions & status)             │
│   • TaskTool & CronTool (Background jobs & schedules)                  │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │
                  TeamTool(project: "backend")
                                    │
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│               Project A Workspace (/apps/backend)                      │
│                  Worker Session: [hash]-main                           │
│                                                                        │
│   [Worker Tools]:                                                      │
│   • FileReadTool / FileEditTool / FileWriteTool (scoped to /apps/backend)
│   • BashTool (cargo test, git branch, linter)                          │
│   • Local MemoryStore (.baoclaw/memory.jsonl)                          │
└────────────────────────────────────────────────────────────────────────┘
```

### Layer 1: CWD Isolation (`default_home_workspace_dir`)

- Define `engine::session_persistence::default_home_workspace_dir()`:
  - Returns `$BAOCLAW_HOME/workspace` (default: `~/.baoclaw/workspace`).
  - Ensures the directory exists (`fs::create_dir_all`).
  - Ensures a `.gitignore` exists containing `*\n!.gitignore` so scratch files are ignored by default.
- In `baoclaw-core/src/main.rs` & `startup.rs`:
  - `bootstrap_home_session_in`: pass `default_home_workspace_dir()` as `home_cwd`.
  - In `main.rs::handle_client`: when `shared_session_id == "home"`, bind `work_cwd` to `default_home_workspace_dir()`.

### Layer 2: Role-Based Tool Scoping

- In `build_shared_engine` or `PermissionBridge`:
  - When `session_id == "home"`:
    - Restrict write grants (`granted_write_dirs`) exclusively to `default_home_workspace_dir()`.
    - Prevent `FileWriteTool` and `FileEditTool` from escaping `~/.baoclaw/workspace`.
    - If `BashTool` is invoked in Home Base, set working directory to `~/.baoclaw/workspace` and inject safety checks against raw home path traversal.

### Layer 3: `TeamTool` Fail-Fast Guard

- In `baoclaw-core/src/tools/builtins/team_tool.rs::resolve_target_project`:
  - Check whether `caller_cwd` equals `default_home_workspace_dir()` or `$HOME` (Home Base context).
  - If `target_project_name` is `None` in Home Base:
    - Query `ProjectRegistry`:
      - `len() == 1`: Auto-target the single registered project `(cwd, description)`. Record info: `"[team-orchestration] Auto-targeted single registered project: {}"`
      - `len() == 0`: Return `ToolError::ExecutionFailed("No projects are registered in BaoClaw. Register a project workspace first using ProjectTool(operation: 'register', cwd: '/path/to/project').")`.
      - `len() > 1`: Return `ToolError::ExecutionFailed("Cannot dispatch team from Home Base without a target project. Multiple projects are registered ({}). Use ProjectTool(operation: 'list') to view workspaces and specify 'project': '<name>' in TeamTool.")`.

### Layer 4: System Prompt Doctrine Hardening

- In `baoclaw-core/src/startup.rs::build_home_orchestrator_prompt`:
  ```markdown
  # Engineering Director & Orchestrator Mode (Home HQ)

  You are operating from the user's central Home Base (Command HQ). You oversee all registered project repositories.

  ## Core Doctrine: Strict Delegation

  1. **Never Write Code Directly in Home Base**: You do not modify code files, author application features, or execute build commands directly in Home Base.
  2. **Workspace Delegation Workflow**:
     - Step 1: Identify the target repository using `ProjectTool(operation: "list")` or `ProjectTool(operation: "get", query: "...")`.
     - Step 2: Dispatch a specialized sub-agent or multi-agent team into that repository using `TeamTool(project: "<target>", task: "...")`.
     - Step 3: Receive and synthesize the upstream findings or deliverables, presenting an executive summary to the user.
  3. **Ambiguity Handling**:
     - If the user's request pertains to a specific codebase but does not name the project, inspect registered projects via `ProjectTool`. If multiple projects exist, ask the user to clarify which project to target before dispatching.
  ```

---

## 4. Touch Surfaces & Semantic Grouping

### A. Session Persistence & Workspace Paths (`baoclaw-core/src/engine/session_persistence.rs`)

- Add `default_home_workspace_dir()` returning `PathBuf`.
- Add automatic scratch workspace initialization with `.gitignore`.

### B. Daemon Startup & Client Initialization (`baoclaw-core/src/`)

- `startup.rs`:
  - Update `bootstrap_home_session_in` to use `default_home_workspace_dir()`.
  - Update `build_home_orchestrator_prompt()` with strict delegation doctrine.
- `main.rs`:
  - Update `handle_client` shared session `"home"` mapping from `$HOME` to `default_home_workspace_dir()`.
  - Ensure permission write boundaries in `home` engine are constrained to scratch workspace.

### C. Tool Scoping & Fail-Fast Guards (`baoclaw-core/src/tools/builtins/`)

- `team_tool.rs`:
  - Update `resolve_target_project()` to detect Home Base caller context.
  - Implement single-project auto-targeting and multi-project fail-fast error.
- `project_tool.rs`:
  - Ensure `ProjectTool` documentation and examples align with the Home Base discovery flow.

### D. Documentation & Verification (`docs/` & `_plan/`)

- `docs/INTERNALS.md`: Document Home Base scratchpad workspace and Orchestrator delegation doctrine.
- `_plan/INDEX.md`: Register this refactoring plan under Tactical Refactorings.

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Home Scratchpad Workspace Creation & CWD Scoping

- [x] In `baoclaw-core/src/engine/session_persistence.rs`:
  - Implement `pub fn default_home_workspace_dir() -> PathBuf`.
  - Ensure directory and `.gitignore` (`*\n!.gitignore`) are created idempotently.
  - Add unit test `test_default_home_workspace_dir_creation`.
- [x] In `baoclaw-core/src/startup.rs::bootstrap_home_session_in`:
  - Use `default_home_workspace_dir()` as the default `home_cwd`.
- [x] In `baoclaw-core/src/main.rs::handle_client`:
  - When `shared_session_id == "home"`, assign `work_cwd = default_home_workspace_dir()`.

### Phase 2: Role-Based Tool Scoping & Home Write Boundary

- [x] In `baoclaw-core/src/main.rs::build_shared_engine`:
  - When `session_id == "home"`, restrict `granted_write_dirs` to `default_home_workspace_dir()` and `~/.baoclaw`.
  - Prevent write escape outside the scratch workspace in Home Base.
- [x] Add unit test verifying write permission refusal outside `~/.baoclaw/workspace` when session is `"home"`.

### Phase 3: `TeamTool` Home Base Fail-Fast Guard

- [x] In `baoclaw-core/src/tools/builtins/team_tool.rs::resolve_target_project`:
  - Check if `target_project_name.is_none()` and caller is in Home Base.
  - Implement 1-project auto-resolution with logging.
  - Implement 0-project and >1-project actionable `ToolError::ExecutionFailed`.
- [x] Add unit tests in `team_tool.rs`:
  - `test_team_tool_home_auto_resolves_single_project`
  - `test_team_tool_home_fails_fast_on_multiple_projects`
  - `test_team_tool_home_fails_fast_on_empty_registry`

### Phase 4: System Prompt Doctrine Hardening & Documentation

- [x] In `baoclaw-core/src/startup.rs::build_home_orchestrator_prompt`:
  - Replace prompt text with the enhanced 3-step delegation doctrine and ambiguity handling instructions.
- [x] Update `docs/INTERNALS.md` and `docs/TEAMS.md` reflecting the Home Base workspace separation and delegation workflow.
- [x] Update `_plan/INDEX.md` registering this plan.

### Phase 5: Verification & End-to-End Testing

- [x] Run `cargo test --bin baoclaw-core startup`.
- [x] Run `cargo test --lib tools::builtins::team_tool`.
- [x] Run `cargo clippy --all-targets --all-features -- -D warnings`.
- [x] Run `cargo fmt --check` and `npx prettier --check`.
- [x] Test live daemon handshake with `shared_session_id: "home"` verifying CWD is `~/.baoclaw/workspace`.

---

## 6. Acceptance Criteria

1. **Given** a newly started daemon, **when** the `home` session is initialized, **then** its `cwd` points to `~/.baoclaw/workspace/` and never directly to `/home/user`.
2. **Given** an agent running in `session_id: "home"`, **when** it attempts to write a file outside `~/.baoclaw/workspace/`, **then** the permission gate or tool fails safe.
3. **Given** Home Base with exactly 1 project registered in `ProjectRegistry`, **when** `TeamTool` is invoked without a `project` parameter, **then** it automatically resolves that project and executes inside its repository directory.
4. **Given** Home Base with multiple registered projects, **when** `TeamTool` is invoked without a `project` parameter, **then** it fails fast with an actionable error listing registered workspaces.
5. **Given** an AI model in `session_id: "home"`, **when** inspecting the system prompt, **then** it explicitly contains the Engineering Director delegation doctrine prohibiting direct code authoring.

---

## 7. Rollout and Rollback

- **Rollout**: Drop-in daemon upgrade. Existing project sessions continue to operate against their repository working directories with zero disruption. Existing `home.json` sessions have their `cwd` updated to `~/.baoclaw/workspace`.
- **Rollback**: Revert changes in `main.rs`, `startup.rs`, `session_persistence.rs`, and `team_tool.rs`. `home` session returns to using `$HOME`.

---

## 8. Implementation Log with Deviations

| Date       | Task                          | Done | Deviation | Rationale                                                                                                                | Follow-up                              |
| ---------- | ----------------------------- | ---- | --------- | ------------------------------------------------------------------------------------------------------------------------ | -------------------------------------- |
| 2026-10-07 | Plan Specification            | Yes  | None      | Architectural refactoring plan definition                                                                                | Ready for approval & implementation    |
| 2026-10-07 | Four-Layer Implementation     | Yes  | None      | Implemented CWD scratchpad isolation, role-based tool exclusion, Home Base fail-fast guard, and hardened prompt doctrine | All unit and integration tests passing |
| 2026-10-07 | Audit & Skill Synchronization | Yes  | None      | Audited 4-layer isolation, synchronized .baoclaw/skills/team-orchestration/SKILL.md, and validated formatting            | Ready for commit                       |

---

## 9. Definition of Done

- All 4 layers designed, documented, and reviewed.
- Hermetic test cases specified for all edge cases (single-project auto-resolve, multi-project fail-fast, scratchpad isolation).
- Full compatibility with upcoming Plan 20 (Ephemeral Git Worktrees) and Plan 22 (Unified Search).

---

## See also

- [Plan 08B: Persistent Home Base Session & Gateway Routing](08b-persistent-home-session-and-gateways.md)
- [Plan 08C: Multi-Project Fleet Management & Natural Language Dispatch](08c-multiproject-fleet-and-dispatch.md)
- [Plan 11: Multi-Workspace & Project Discovery Tool](2026-10-05-runtime-tools-11-project-tool.md)
- [Plan 20: Ephemeral Git Worktree Team Workspaces](2026-10-07-team-orchestration-20-git-worktree-team-workspaces.md)

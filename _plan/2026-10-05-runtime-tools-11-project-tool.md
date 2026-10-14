# Plan 11: Multi-Workspace & Project Discovery Tool (ProjectTool)

> **Scope**: Implement an autonomous `ProjectTool` in `baoclaw-core/src/tools/builtins/project_tool.rs`, exposing the
> daemon's existing `ProjectRegistry` (`baoclaw-core/src/engine/projects.rs`) to the LLM agent for listing registered
> workspaces, querying project paths, auto-registering new repositories, and discovering project targets for `TeamTool`.
> **Target Date**: 2026-10-08  
> **Status**: Implemented  
> **Depends on**: none (leverages existing `ProjectRegistry` in `baoclaw-core/src/engine/projects.rs`)  
> **Blocks**: none

---

## 1. Executive Summary

BaoClaw provides a multi-workspace project registry (`baoclaw-core/src/engine/projects.rs`) that persists project records across daemon restarts in `~/.baoclaw/projects.json`. Each entry maps an 8-character UUID (`id`) to an absolute filesystem directory (`cwd`), human-readable `description`, creation timestamp, and `last_accessed` date. Users can list and switch workspaces via IPC (`projects.list`, `projects.switch`) or slash commands (`/projects`, `/projects <id>`).

Additionally, `TeamTool` (Plan 07A / Plan 08C) accepts a `project: "..."` parameter allowing autonomous agent teams to execute inside arbitrary project workspaces or Home HQ.

However, the autonomous AI agent currently has **no tool** to query or discover this registry. If a user asks in natural language:

- _"What projects or repositories are currently registered in BaoClaw?"_
- _"Run a security audit on the analytics service"_
- _"Register the current folder as a project named 'Customer Gateway'"_
- _"Where is the backend workspace located?"_

The agent cannot inspect `~/.baoclaw/projects.json` without resorting to `BashTool` (which triggers interactive user permission confirmations or fails closed in headless engines), or asking the user to manually supply the directory path.

This plan introduces `ProjectTool`:

1. **Tool Interface (`ProjectTool`)**: Exposes `list`, `get`, `register`, and `update` operations with aliases `["projects", "workspace", "ProjectListTool"]`.
2. **Read-Only / Concurrency Safety**: Implements `is_read_only = true` and `is_concurrency_safe = true` for `operation == "list"` and `operation == "get"`, ensuring headless query loops, cron tasks, and sub-agents can query workspace locations without permission blocks.
3. **Flexible Query Resolution**: Wraps `ProjectRegistry::find_project`, supporting lookup by ID prefix, exact directory path, folder basename, or case-insensitive description match.
4. **Symbiosis with `TeamTool`**: Allows agents in Home Base mode (Plan 08B) or multi-agent orchestrators to discover target project paths dynamically before invoking `TeamTool(project: "...")`.

---

## 2. Goals and Non-goals

### Goals

1. **Workspace Discovery**: Enable LLM agents to list registered projects and locate workspace paths autonomously.
2. **Read-Only Inspection**: Support `operation: "list"` and `operation: "get"` with `is_read_only: true` and `is_concurrency_safe: true`.
3. **Workspace Registration & Metadata**: Allow agents to register new workspace directories or update existing descriptions via `operation: "register"` and `operation: "update"`.
4. **Engine & Kit Integration**: Utilize the existing `Arc<ProjectRegistry>` already wired in `HeadlessEngineKit` and register `ProjectTool` in `core_tools` inside `baoclaw-core/src/startup.rs`.
5. **System Prompt Teaching**: Update system prompts in `baoclaw-core/src/startup.rs` to teach the model how to inspect registered projects before cross-project team dispatches.

### Non-goals

- Modifying the on-disk storage format of `~/.baoclaw/projects.json`.
- Automatically creating directories on disk; registration operates on existing or intended workspace directories.
- Switching the daemon's active interactive shell directory directly; `ProjectTool` provides discovery and metadata registration, while directory context switching remains session-scoped.

---

## 3. Design Decisions & Trade-Offs

| Decision                                              | Alternative Rejected                                                | Why                                                                                                                                             |
| ----------------------------------------------------- | ------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| Single tool `ProjectTool` with `operation` enum       | Creating `ProjectListTool`, `ProjectGetTool`, `ProjectRegisterTool` | Reduces schema clutter in LLM context; aliases (`"projects"`, `"workspace"`, `"ProjectListTool"`) cover varied model calling conventions.       |
| Leverage existing `ProjectRegistry::find_project`     | Re-implementing ad-hoc string filtering                             | Single source of truth; reuses tested 5-tier fuzzy matching (ID prefix, exact CWD, directory basename, description match, canonical disk path). |
| Mark `list` and `get` as read-only / concurrency-safe | Prompting for user confirmation on every project check              | Read-only discovery must never block headless workflows (sub-agents, cron jobs, background tasks).                                              |
| Default `cwd` to current session directory if omitted | Requiring absolute paths on every registration                      | Minimizes model friction when user says "register this project".                                                                                |

---

## 4. File Structure & Target Modules

```text
baoclaw-core/
  src/
    tools/builtins/
      mod.rs                          # Export ProjectTool
      project_tool.rs                 # Implement ProjectTool with list, get, register, update
      project_tool_tests.rs           # Comprehensive unit tests for ProjectTool
    startup.rs                        # Register ProjectTool in core_tools and update system prompts
```

---

## 5. Architecture & Data Flow

```text
┌────────────────────────────────────────────────────────────────────────┐
│                        AI Agent Conversation                           │
│   User: "Run unit tests on the payment gateway"                        │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │ Tool call:
                                    │ ProjectTool(operation: "get",
                                    │             query: "payment gateway")
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                      ProjectTool (Rust Core)                           │
│   • Invokes project_registry.find_project("payment gateway")           │
│   • Returns { id: "a1b2c3d4", cwd: "/home/user/payment-gw", ... }      │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │
                                    │ Agent executes:
                                    │ TeamTool(project: "a1b2c3d4",
                                    │          prompt: "cargo test")
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                  TeamTool / Multi-Project Dispatch                     │
│   • Switches cwd to /home/user/payment-gw                              │
│   • Dispatches sub-agent team inside target project context            │
└────────────────────────────────────────────────────────────────────────┘
```

---

## 6. Technical Specifications & Tool Contract

### 6.1 Tool Definition

```rust
pub struct ProjectTool {
    registry: Arc<crate::engine::projects::ProjectRegistry>,
}

impl Tool for ProjectTool {
    fn name(&self) -> &str {
        "ProjectTool"
    }

    fn aliases(&self) -> Vec<String> {
        vec![
            "projects".to_string(),
            "workspace".to_string(),
            "ProjectListTool".to_string(),
        ]
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().to_string(),
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "operation": {
                        "type": "string",
                        "enum": ["list", "get", "register", "update"],
                        "description": "Project operation: 'list' (all projects), 'get' (lookup by query), 'register' (add new workspace), 'update' (edit description)"
                    },
                    "query": {
                        "type": "string",
                        "description": "Search term for 'get' operation: ID prefix, directory basename, or description substring"
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Workspace directory path for 'register' (defaults to current session cwd)"
                    },
                    "description": {
                        "type": "string",
                        "description": "Project description for 'register' or 'update'"
                    },
                    "project_id": {
                        "type": "string",
                        "description": "The project ID or prefix (required for 'update')"
                    }
                },
                "required": ["operation"]
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some("Discover, list, and register multi-workspace projects in BaoClaw".to_string()),
        }
    }

    fn is_read_only(&self, input: &Value) -> bool {
        matches!(
            input.get("operation").and_then(|v| v.as_str()),
            Some("list") | Some("get")
        )
    }

    fn is_concurrency_safe(&self, input: &Value) -> bool {
        self.is_read_only(input)
    }
}
```

### 6.2 Operations

1. **`list`**:
   - Calls `project_registry.list().await`.
   - Returns:
     ```json
     {
       "count": 2,
       "projects": [
         {
           "id": "e4f81c9a",
           "cwd": "/home/user/backend",
           "description": "Main API Backend",
           "created_at": "2026-10-01T12:00:00Z",
           "last_accessed": "2026-10-05T09:30:00Z"
         }
       ]
     }
     ```
2. **`get`**:
   - Takes `query`, calls `project_registry.find_project(query).await`.
   - Returns matched project entry or clear error message if ambiguous or not found.
3. **`register`**:
   - Takes `cwd` (or caller cwd) and `description`.
   - Calls `project_registry.register(cwd, description).await`.
   - Returns `{ "registered": true, "project": { ... } }`.
4. **`update`**:
   - Takes `project_id` and `description`.
   - Calls `project_registry.update_description(id_prefix, description).await`.
   - Returns `{ "updated": true, "project_id": "..." }`.

---

## 7. Step-by-Step Implementation Tasks

- [x] **11.1 `ProjectTool` Implementation**:
  - Create `baoclaw-core/src/tools/builtins/project_tool.rs`.
  - Implement schema, aliases (`projects`, `workspace`, `ProjectListTool`), `is_read_only`, and `is_concurrency_safe`.
  - Wire `list`, `get`, `register`, `update` operations against `Arc<ProjectRegistry>`.
- [x] **11.2 Startup & Tool Registration**:
  - Export `ProjectTool` in `baoclaw-core/src/tools/builtins/mod.rs`.
  - Register `Arc::new(ProjectTool::new(Arc::clone(&project_registry)))` in `core_tools` in `baoclaw-core/src/startup.rs`.
- [x] **11.3 System Prompt & Agent Guidance**:
  - Update `build_team_guidance_prompt()` in `baoclaw-core/src/startup.rs` to teach `ProjectTool(operation: "list" | "get")` as the primary workspace discovery tool before calling `TeamTool(project: "...")`.
- [x] **11.4 Unit & Integration Tests**:
  - Create `baoclaw-core/src/tools/builtins/project_tool_tests.rs`.
  - Test `list`, `get`, `register`, `update` using a temporary directory path via `ProjectRegistry::new_with_path`.
  - Verify that `is_read_only` and `is_concurrency_safe` evaluate to `true` for `list` and `get`.

---

## 8. Acceptance Criteria

1. **Given** a request to list registered projects, **when** calling `ProjectTool(operation: "list")`, **then** it returns all registered workspaces with `is_read_only = true` without interactive prompts.
2. **Given** a project name or substring query, **when** calling `ProjectTool(operation: "get", query: "backend")`, **then** it returns the matching project entry.
3. **Given** an invalid query, **when** calling `ProjectTool(operation: "get", query: "nonexistent")`, **then** it returns a clean, actionable error message.
4. **Given** a new directory path and description, **when** calling `ProjectTool(operation: "register", cwd: "/tmp/sample-proj", description: "Sample")`, **then** the project is added to `projects.json` and returns a generated 8-character ID.
5. **Given** an existing project ID, **when** calling `ProjectTool(operation: "update", project_id: "<id>", description: "New description")`, **then** the updated description is persisted.

---

## 9. Rollout and Rollback

- **Rollout**: Additive built-in tool in `baoclaw-core`. Existing `~/.baoclaw/projects.json` entries are preserved.
- **Rollback**: Remove `ProjectTool` from `core_tools`; existing slash commands (`/projects`) and IPC methods remain completely unaffected.

---

## 10. Implementation Log with Deviations

| Date       | Task                      | Done | Deviation | Rationale                                                                                                                                                                                                                                        | Follow-up                         |
| ---------- | ------------------------- | ---- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------------- |
| 2026-10-05 | Plan Creation             | Yes  | None      | Established autonomous ProjectTool plan                                                                                                                                                                                                          | —                                 |
| 2026-10-05 | Implementation            | Yes  | None      | Implemented ProjectTool, core_tools wiring, prompt guidance, and comprehensive unit tests                                                                                                                                                        | —                                 |
| 2026-10-06 | Review & Robustness Fixes | Yes  | Enhanced  | Added case-insensitivity on `operation` and flexible parameter aliases (`project`/`name`/`id` for `get`, `path` for `register`, `id` for `update`); added actionable `ProjectTool` remediation guidance to `TeamTool` project resolution failure | Tested in `project_tool_tests.rs` |
| 2026-10-06 | Documentation             | Yes  | Complete  | Updated `docs/INTERNALS.md`, `docs/TEAMS.md` (§6.2), and mirrored in `docs/README.zh-CN.md`                                                                                                                                                      | —                                 |

---

## 11. Definition of Done

- All tasks 11.1–11.4 completed.
- `cargo clippy --all-targets --all-features` passes with 0 warnings.
- Unit tests verify all operations (`list`, `get`, `register`, `update`) and permission invariants hermetically using tempdirs.

---

## 12. Planned vs As-Built Symbol Reconciliation

| Planned Symbol        | As-Built Symbol / File                                                | Status       | Notes                                                          |
| --------------------- | --------------------------------------------------------------------- | ------------ | -------------------------------------------------------------- |
| `ProjectGetTool`      | `ProjectTool` in `baoclaw-core/src/tools/builtins/project_tool.rs:14` | `SUPERSEDED` | Unified into single `ProjectTool` with `operation: "get"`      |
| `ProjectRegisterTool` | `ProjectTool` in `baoclaw-core/src/tools/builtins/project_tool.rs:14` | `SUPERSEDED` | Unified into single `ProjectTool` with `operation: "register"` |

---

## See also

- [Plan 08B: Persistent Home Base Session](08b-persistent-home-session-and-gateways.md)
- [Plan 08C: Multi-Project Fleet & Dispatch](08c-multiproject-fleet-and-dispatch.md)
- [Plan 12: Autonomous Cron & Reminder Tool (CronTool)](2026-10-05-runtime-tools-12-cron-tool.md)
- [Plan 13: Background Task Management Tool (TaskTool)](2026-10-05-runtime-tools-13-task-tool.md)
- [Plan 16: Cross-Project (Multi-Workspace) Asset & Dependency Tracking](2026-10-05-freshness-evolution-16-cross-project-asset-dependency-tracking.md)
- [Engineering Plans Index](INDEX.md)

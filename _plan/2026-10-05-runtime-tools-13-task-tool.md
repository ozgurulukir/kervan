# Plan 13: Background Task Management Tool (TaskTool)

> **Scope**: Implement an autonomous `TaskTool` in `baoclaw-core/src/tools/builtins/task_tool.rs`, exposing the daemon's
> existing `TaskManager` (`baoclaw-core/src/engine/task_manager.rs`) to the LLM agent for launching, inspecting, and
> controlling asynchronous background tasks.
> **Target Date**: 2026-10-08
> **Status**: Completed
> **Depends on**: none (leverages existing `TaskManager` in `baoclaw-core/src/engine/task_manager.rs`)
> **Blocks**: none

---

## 1. Executive Summary

BaoClaw provides an asynchronous background task manager (`baoclaw-core/src/engine/task_manager.rs`) that executes tasks in independent `QueryEngine` instances concurrently with the primary user session. Each background task runs with full interactive parity (tools, memory, telemetry, token accounting) and broadcasts completion events. Users can control background tasks via IPC (`taskStart`, `taskStop`, `taskList`, `taskStatus`) and slash commands (`/task create`, `/task stop`, `/tasks`).

However, the autonomous AI agent currently has **no tool** to spawn or monitor background tasks. If a user asks:

- _"Start running the full integration test suite in the background while we continue refactoring"_
- _"Check if that long-running benchmark has finished and show me the output"_
- _"Cancel the background migration task"_

The agent cannot initiate or monitor background tasks autonomously.

This plan introduces `TaskTool`:

1. **Tool Interface (`TaskTool`)**: Exposes `start`, `status`, `list`, and `stop` operations with aliases `["task", "bg_task", "background_task"]`.
2. **Read-Only / Concurrency Safety**: Implements `is_read_only = true` and `is_concurrency_safe = true` for `operation == "list"` and `operation == "status"`, preventing headless engines from failing closed during progress checks.
3. **Anti-Forkbomb Recursion Guard**: Restricts background tasks from spawning nested background tasks (recursion depth limit $\le 1$).
4. **Context & Working Directory Preservation**: Inherits the current workspace `cwd` and project scope for background execution.

---

## 2. Goals and Non-goals

### Goals

1. **Autonomous Background Spawning**: Enable the agent to offload long-running computations, benchmarks, or builds into the daemon's background task pool.
2. **Status Polling & Result Retrieval**: Provide `status` and `list` operations to inspect task state (`Running`, `Completed`, `Failed`, `Aborted`) and retrieve finished output strings.
3. **Cooperative Cancellation**: Allow the agent to cancel tasks using `abort_handles` via `operation: "stop"`.
4. **Permission Safety**: Ensure `list` and `status` queries execute without interactive confirmation prompts (`is_read_only = true`).
5. **Anti-Forkbomb Safety**: Exclude `TaskTool` from the tool snapshot passed into spawned background tasks to eliminate runaway recursive process trees.

### Non-goals

- Streaming real-time terminal stdout/stderr line-by-line back into the parent turn; completed results or status queries provide sufficient structured summaries.
- Modifying `TaskManager`'s internal storage or `watch::channel` abort mechanics.
- Bypassing the daemon-wide concurrency limit (`max_concurrent_tasks`).

---

## 3. Design Decisions & Trade-Offs

| Decision                                                                         | Alternative Rejected                                       | Why                                                                                                                 |
| -------------------------------------------------------------------------------- | ---------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Share existing `Arc<TaskManager>` from `SharedState`                             | Creating a separate task runner per session                | Single source of truth; tasks started by the agent appear in `/tasks` slash commands, gateways, and web dashboards. |
| Exclude `TaskTool` from background task tools (`snapshot_without(["TaskTool"])`) | Unrestricted tool inheritance                              | Prevents runaway recursive task spawning (forkbomb prevention invariant).                                           |
| Return task ID immediately on `start`                                            | Blocking the agent turn until the background task finishes | Background tasks are intended for asynchronous work; the parent turn continues immediately.                         |
| Automatic cwd inheritance                                                        | Defaulting to daemon home directory                        | Ensures build scripts, linter commands, and tests execute within the correct project workspace.                     |

---

## 4. File Structure & Target Modules

```text
baoclaw-core/
  src/
    engine/
      kit.rs                          # Add pub task_manager: Option<Arc<TaskManager>> to HeadlessEngineKit
    tools/builtins/
      mod.rs                          # Export TaskTool
      task_tool.rs                    # Implement TaskTool with start, status, list, stop
      task_tool_tests.rs              # Comprehensive unit tests for TaskTool
    startup.rs                        # Thread TaskManager into kit and core_tools, update system prompt
```

---

## 5. Architecture & Data Flow

```text
┌────────────────────────────────────────────────────────────────────────┐
│                        AI Agent Conversation                           │
│   User: "Run the full benchmark suite in the background"               │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │ Tool call:
                                    │ TaskTool(operation: "start",
                                    │          description: "benchmarks",
                                    │          prompt: "cargo bench...")
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                       TaskTool (Rust Core)                             │
│   • Validates anti-forkbomb recursion limit                            │
│   • Calls task_manager.start_task(...)                                 │
│   • Returns task_id: "task-9f8a1b2c"                                   │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                  TaskManager (engine/task_manager.rs)                  │
│   • Spawns independent QueryEngine in background tokio task            │
│   • Tracks status: Running -> Completed(result)                        │
│   • Supports cooperative abort via watch::Sender<bool>                 │
└────────────────────────────────────────────────────────────────────────┘
```

---

## 6. Detailed Technical Specifications

### 6.1 `TaskTool` Struct & Trait Implementation

```rust
pub struct TaskTool {
    task_manager: Arc<TaskManager>,
}

impl TaskTool {
    pub fn new(task_manager: Arc<TaskManager>) -> Self {
        Self { task_manager }
    }
}

#[async_trait]
impl Tool for TaskTool {
    fn name(&self) -> &str {
        "TaskTool"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["task", "bg_task", "background_task", "BackgroundTaskTool"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "operation": {
                    "type": "string",
                    "enum": ["start", "status", "list", "stop"],
                    "description": "Operation: start (launch background task), status (check task state/result), list (show all tasks), stop (abort task)"
                },
                "task_id": {
                    "type": "string",
                    "description": "Task identifier returned by start (required for 'status' and 'stop')"
                },
                "description": {
                    "type": "string",
                    "description": "Human-readable label for the task (required for 'start')"
                },
                "prompt": {
                    "type": "string",
                    "description": "The exact prompt instructions to run in the background (required for 'start')"
                }
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some("Launch and manage asynchronous background tasks in the BaoClaw daemon".to_string()),
        }
    }

    fn is_read_only(&self, input: &Value) -> bool {
        let op = input.get("operation").and_then(|v| v.as_str()).unwrap_or("");
        matches!(op, "list" | "status")
    }

    fn is_concurrency_safe(&self, input: &Value) -> bool {
        self.is_read_only(input)
    }
}
```

### 6.2 Operations

1. **`list`**:
   - Calls `task_manager.list_tasks().await`.
   - Returns `{ "tasks": [ { "id": "...", "description": "...", "status": "Running|Completed|Failed|Aborted", "created_at": "..." } ] }`.
2. **`status`**:
   - Takes `task_id`, calls `task_manager.get_task(id).await`.
   - Returns full task detail including `result` text and `completed_at`.
3. **`start`**:
   - Takes `description` and `prompt`.
   - Inherits `context.cwd` and launches via `task_manager.start_task(...)`.
   - Returns `{ "started": true, "task_id": "...", "description": "..." }`.
4. **`stop`**:
   - Takes `task_id`, triggers cooperative abort via `task_manager.stop_task(id)`.
   - Returns `{ "stopped": true, "task_id": "..." }`.

---

## 7. Step-by-Step Implementation Tasks

- [x] **13.1 `HeadlessEngineKit` Update**:
  - Add `pub task_manager: Option<Arc<TaskManager>>` to `HeadlessEngineKit` in `baoclaw-core/src/engine/kit.rs`.
  - Pass `task_manager` into `headless_kit` in `baoclaw-core/src/main.rs`.
- [x] **13.2 `TaskTool` Implementation**:
  - Create `baoclaw-core/src/tools/builtins/task_tool.rs`.
  - Implement schema, aliases, `is_read_only`, and `is_concurrency_safe`.
  - Wire `start`, `status`, `list`, `stop`.
  - Enforce anti-forkbomb check (omit `TaskTool` from background child engines).
- [x] **13.3 Startup & Tool Registration**:
  - Export `TaskTool` in `baoclaw-core/src/tools/builtins/mod.rs`.
  - Register `Arc::new(TaskTool::new(Arc::clone(&task_manager)))` in `startup.rs`.
- [x] **13.4 System Prompt & Teaching**:
  - Update `build_team_guidance_prompt()` in `startup.rs` to teach `TaskTool` usage for asynchronous operations.
- [x] **13.5 Unit & Integration Tests**:
  - Create `baoclaw-core/src/tools/builtins/task_tool_tests.rs` verifying lifecycle, status checking, cancellation, and concurrency safety.

---

## 8. Acceptance Criteria

1. **Given** a request to list background tasks, **when** calling `TaskTool(operation: "list")`, **then** it returns all registered tasks with `is_read_only = true` without interactive prompts.
2. **Given** a long-running prompt, **when** calling `TaskTool(operation: "start", description: "test", prompt: "sleep 1")`, **then** it returns immediately with a valid `task_id` while execution continues in background.
3. **Given** a running task ID, **when** calling `TaskTool(operation: "status", task_id: "<id>")`, **then** it returns current progress and status.
4. **Given** a running task ID, **when** calling `TaskTool(operation: "stop", task_id: "<id>")`, **then** the task aborts and transitions to `Aborted`.
5. **Given** a background task executing an engine turn, **when** inspecting its tool registry, **then** `TaskTool` is excluded to prevent forkbomb recursion.

---

## 9. Rollout and Rollback

- **Rollout**: Internal additive tool in `baoclaw-core`. Existing `/task` slash commands and IPC methods remain 100% compatible.
- **Rollback**: Remove `TaskTool` from `core_tools`; running background tasks in `TaskManager` continue operating.

---

## 10. Implementation Log with Deviations

| Date       | Task                          | Done | Deviation | Rationale                                                                                        | Follow-up |
| ---------- | ----------------------------- | ---- | --------- | ------------------------------------------------------------------------------------------------ | --------- |
| 2026-10-05 | Plan Creation                 | Yes  | None      | Established autonomous TaskTool plan                                                             | —         |
| 2026-10-06 | 13.1 HeadlessEngineKit Update | Yes  | None      | Added task_manager to kit and main.rs                                                            | —         |
| 2026-10-06 | 13.2 TaskTool Implementation  | Yes  | None      | Implemented start, status, list, stop with flexible ID resolution                                | —         |
| 2026-10-06 | 13.3 Startup & Registration   | Yes  | None      | Created TaskManager in build_engine_registry, installed in tail, passed to assemble_shared_state | —         |
| 2026-10-06 | 13.4 System Prompt & Teaching | Yes  | None      | Added TaskTool guidance to build_team_guidance_prompt                                            | —         |
| 2026-10-06 | 13.5 Tests & Docs             | Yes  | None      | Added task_tool_tests.rs; updated docs/FEATURES.md, INTERNALS.md, and README.zh-CN.md            | —         |
| 2026-10-06 | Review & Hardening            | Yes  | None      | Added relative cwd resolution, field aliases, kit.task_manager defense-in-depth, fixed clippy    | —         |

---

## 11. Definition of Done

- All tasks 13.1–13.5 completed.
- `cargo clippy --all-targets --all-features` passes with 0 warnings.
- Unit tests verify task lifecycle, cancellation, anti-forkbomb exclusion, and concurrency safety.

---

## See also

- [Plan 11: Multi-Workspace & Project Discovery Tool (ProjectTool)](2026-10-05-runtime-tools-11-project-tool.md)
- [Plan 12: Autonomous Cron & Reminder Tool (CronTool)](2026-10-05-runtime-tools-12-cron-tool.md)
- [Plan 07A: TeamTool Core Contract](07a-team-tool-core-contract.md)
- [Engineering Plans Index](INDEX.md)

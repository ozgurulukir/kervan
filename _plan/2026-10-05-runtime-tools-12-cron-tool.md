# Plan 12: Autonomous Cron & Reminder Tool (CronTool)

> **Scope**: Implement an autonomous `CronTool` in `baoclaw-core/src/tools/builtins/cron_tool.rs`, exposing the daemon's
> existing `CronManager` (`baoclaw-core/src/engine/cron.rs`) to the LLM agent for scheduling recurring background jobs,
> periodic health checks, and future reminders.
> **Target Date**: 2026-10-08
> **Status**: Completed
> **Depends on**: none (leverages existing `CronManager` in `baoclaw-core/src/engine/cron.rs`)
> **Blocks**: none

---

## 1. Executive Summary

BaoClaw includes a durable cron scheduler (`baoclaw-core/src/engine/cron.rs`) that persists periodic jobs across daemon restarts in `~/.baoclaw/cron.json`. Each job runs in an independent query engine session and broadcasts completion results across connected clients (CLI, Telegram, WhatsApp, Web). Users can manage cron jobs externally via IPC (`cron.list`, `cron.add`, etc.) or slash commands (`/cron`).

However, the autonomous AI agent currently has **no tool** to interact with this scheduler. If a user tells the agent in natural language:

- _"Remind me tomorrow at 9 AM to check PR #42"_
- _"Every 2 hours, run cargo check and notify me if there are warnings"_
- _"Set up a daily audit of the dependency freshness"_

The agent cannot schedule the task and must apologize or advise the user to use the `/cron` slash command manually.

This plan introduces `CronTool`:

1. **Tool Interface (`CronTool`)**: Exposes `list`, `add`, `remove`, and `toggle` operations with aliases `["schedule", "reminder", "cron"]`.
2. **Headless Engine Kit & Tool Registry Wiring**: Threads `Arc<CronManager>` through `HeadlessEngineKit` and registers `CronTool` in `core_tools` inside `baoclaw-core/src/startup.rs`.
3. **Read-Only / Concurrency Safety**: Implements `is_read_only = true` and `is_concurrency_safe = true` when `operation == "list"`, ensuring headless agents and sub-agent teams never fail closed on inspections.
4. **Natural Schedule Parsing**: Supports standard BaoClaw schedules (`"every 30m"`, `"every 2h"`, `"daily 09:00"`, `"weekly mon 09:00"`) plus relative one-shot delays (`"in 30m"`, `"in 2h"`).

---

## 2. Goals and Non-goals

### Goals

1. **Autonomous Scheduling**: Enable LLM agents to schedule recurring jobs and one-shot reminders on behalf of the user via tool calls.
2. **Read-Only Inspection**: Support `operation: "list"` with `is_read_only: true` and `is_concurrency_safe: true` so agents can check existing schedules without interactive permission blocks.
3. **Engine Integration**: Thread `Arc<CronManager>` from `SharedState` through `HeadlessEngineKit` into `ToolRegistry`.
4. **Schedule Validation & Feedback**: Return actionable validation errors if a model provides an invalid schedule format, explaining accepted patterns.
5. **System Prompt Teaching**: Update `baoclaw-core/src/startup.rs` system prompts instructing the model on when and how to schedule jobs.

### Non-goals

- Modifying the underlying `CronManager` execution loop or IPC broadcast format.
- Adding arbitrary cron expressions with second-level precision (30-second tick resolution is preserved).
- Allowing sub-agents to bypass user-level budget caps configured in `~/.baoclaw/config.json`.

---

## 3. Design Decisions & Trade-Offs

| Decision                                              | Alternative Rejected                                            | Why                                                                                                            |
| ----------------------------------------------------- | --------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| Share existing `Arc<CronManager>` from `SharedState`  | Creating a secondary agent-only cron store                      | Single source of truth; jobs scheduled by the agent appear immediately in `/cron` slash commands and Web UI.   |
| Single tool `CronTool` with `operation` enum          | Multiple tools (`ScheduleTool`, `CronListTool`, `ReminderTool`) | Minimizes tool registry bloat; tool aliases (`"schedule"`, `"reminder"`) capture varied model intents cleanly. |
| Strict schema validation with human-readable examples | Silent parsing fallbacks                                        | LLM models quickly correct schedule syntax when returned an explicit error like `"Expected 'every <N>m         | h', 'daily HH:MM', or 'weekly <day> HH:MM'"`. |
| Project-scoped cwd binding                            | Always executing in Home directory                              | Allows the agent to bind scheduled checks to the current active workspace repository (`cwd`).                  |

---

## 4. File Structure & Target Modules

```text
baoclaw-core/
  src/
    engine/
      kit.rs                          # Add pub cron: Option<Arc<CronManager>> to HeadlessEngineKit
    tools/builtins/
      mod.rs                          # Export CronTool
      cron_tool.rs                    # Implement CronTool with list, add, remove, toggle
      cron_tool_tests.rs              # Comprehensive unit tests for CronTool
    startup.rs                        # Thread CronManager into kit and core_tools, update system prompt
```

---

## 5. Architecture & Data Flow

```text
┌────────────────────────────────────────────────────────────────────────┐
│                        AI Agent Conversation                           │
│     User: "Every 4 hours, verify that git status is clean"             │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │ Tool call:
                                    │ CronTool(operation: "add",
                                    │          name: "git-clean-check",
                                    │          schedule: "every 4h",
                                    │          prompt: "Check git status...")
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                       CronTool (Rust Core)                             │
│   • Validates schedule & project cwd                                   │
│   • Calls cron_manager.add_job(...)                                    │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                    CronManager (engine/cron.rs)                        │
│   • Persists to ~/.baoclaw/cron.json                                   │
│   • Ticks every 30s in daemon background task                          │
│   • Broadcasts results over IPC & Gateway channels                     │
└────────────────────────────────────────────────────────────────────────┘
```

---

## 6. Detailed Technical Specifications

### 6.1 `CronTool` Struct & Trait Implementation

```rust
pub struct CronTool {
    cron: Arc<CronManager>,
}

impl CronTool {
    pub fn new(cron: Arc<CronManager>) -> Self {
        Self { cron }
    }
}

#[async_trait]
impl Tool for CronTool {
    fn name(&self) -> &str {
        "CronTool"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["cron", "schedule", "reminder", "ScheduleTool"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "operation": {
                    "type": "string",
                    "enum": ["list", "add", "remove", "toggle"],
                    "description": "Operation to perform: list (view jobs), add (create new job), remove (delete job), toggle (enable/disable)"
                },
                "name": {
                    "type": "string",
                    "description": "Short descriptive name for the job (required for 'add')"
                },
                "prompt": {
                    "type": "string",
                    "description": "The exact prompt instructions the autonomous engine will execute on each tick (required for 'add')"
                },
                "schedule": {
                    "type": "string",
                    "description": "Schedule pattern: 'every 30m', 'every 2h', 'daily 09:00', 'weekly mon 09:00' (required for 'add')"
                },
                "job_id": {
                    "type": "string",
                    "description": "The 8-character job ID (required for 'remove' and 'toggle')"
                }
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some("Schedule and manage periodic background jobs and reminders in BaoClaw".to_string()),
        }
    }

    fn is_read_only(&self, input: &Value) -> bool {
        input.get("operation").and_then(|v| v.as_str()) == Some("list")
    }

    fn is_concurrency_safe(&self, input: &Value) -> bool {
        self.is_read_only(input)
    }
}
```

### 6.2 Operations

1. **`list`**:
   - Returns array of active jobs: `{ "jobs": [ { "id": "...", "name": "...", "schedule": "...", "enabled": true, "last_run": "..." } ] }`.
2. **`add`**:
   - Validates `name`, `prompt`, `schedule`.
   - Binds `cwd` to `context.cwd`.
   - Returns `{ "created": true, "job_id": "...", "schedule": "..." }`.
3. **`remove`**:
   - Takes `job_id`, calls `cron_manager.remove_job(id)`.
   - Returns `{ "removed": true, "job_id": "..." }`.
4. **`toggle`**:
   - Takes `job_id`, calls `cron_manager.toggle_job(id)`.
   - Returns `{ "toggled": true, "enabled": bool }`.

---

## 7. Step-by-Step Implementation Tasks

- [x] **12.1 `HeadlessEngineKit` Update**:
  - Add `pub cron: Option<Arc<CronManager>>` to `HeadlessEngineKit` in `baoclaw-core/src/engine/kit.rs`.
  - Pass `cron_manager` into `headless_kit` in `baoclaw-core/src/main.rs`.
- [x] **12.2 `CronTool` Implementation**:
  - Create `baoclaw-core/src/tools/builtins/cron_tool.rs`.
  - Implement schema, aliases, `is_read_only`, and `is_concurrency_safe`.
  - Wire `list`, `add`, `remove`, `toggle` with robust error messages.
- [x] **12.3 Startup & Tool Registration**:
  - Export `CronTool` in `baoclaw-core/src/tools/builtins/mod.rs`.
  - Register `Arc::new(CronTool::new(Arc::clone(&cron_manager)))` in `core_tools` in `startup.rs`.
- [x] **12.4 System Prompt & Teaching**:
  - Update `build_team_guidance_prompt()` in `startup.rs` to teach `CronTool(operation: "add" | "list")`.
- [x] **12.5 Unit & Integration Tests**:
  - Create `baoclaw-core/src/tools/builtins/cron_tool_tests.rs` verifying list, add, remove, toggle, and concurrency invariants.

---

## 8. Acceptance Criteria

1. **Given** a request to list cron jobs, **when** calling `CronTool(operation: "list")`, **then** it returns registered jobs without prompting for interactive permission (`is_read_only = true`).
2. **Given** a valid schedule (`"every 1h"`), **when** calling `CronTool(operation: "add", name: "test", prompt: "echo hi", schedule: "every 1h")`, **then** the job is persisted to `~/.baoclaw/cron.json` and returns a valid job ID.
3. **Given** an invalid schedule format (e.g. `"tomorrow"`), **when** calling `CronTool(operation: "add")`, **then** it returns an actionable error explaining accepted formats.
4. **Given** a job ID, **when** calling `CronTool(operation: "toggle", job_id: "<id>")`, **then** the job's `enabled` state flips and persists.
5. **Given** a job ID, **when** calling `CronTool(operation: "remove", job_id: "<id>")`, **then** the job is cleanly removed from `CronManager`.

---

## 9. Rollout and Rollback

- **Rollout**: Internal additive tool in `baoclaw-core`. Existing jobs in `~/.baoclaw/cron.json` are preserved.
- **Rollback**: Remove `CronTool` from `core_tools`; existing `/cron` slash command and IPC methods remain completely unaffected.

---

## 10. Implementation Log with Deviations

| Date       | Task                      | Done | Deviation | Rationale                                                                                                                                       | Follow-up                      |
| ---------- | ------------------------- | ---- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------ |
| 2026-10-05 | Plan Creation             | Yes  | None      | Established autonomous CronTool plan                                                                                                            | —                              |
| 2026-10-06 | Implementation & Testing  | Yes  | None      | Implemented CronTool, wired through HeadlessEngineKit and startup, added new_with_path seam, comprehensive unit tests, and docs                 | —                              |
| 2026-10-06 | Review & Robustness Fixes | Yes  | Enhanced  | Added flexible job resolution (`resolve_job`: case-insensitivity, `#` prefix, 4-char prefix, job name), `get` operation, query filter in `list` | Tested in `cron_tool_tests.rs` |
| 2026-10-06 | Documentation             | Yes  | Complete  | Updated `docs/INTERNALS.md`, `docs/FEATURES.md`, and mirrored in `docs/README.zh-CN.md`                                                         | —                              |

---

## 11. Definition of Done

- All tasks 12.1–12.5 completed.
- `cargo clippy --all-targets --all-features` passes with 0 warnings.
- Unit tests verify schedule parsing, CRUD operations, and permission invariants.

---

## 12. Planned vs As-Built Symbol Reconciliation

| Planned Symbol | As-Built Symbol / File                                          | Status       | Notes                                                   |
| -------------- | --------------------------------------------------------------- | ------------ | ------------------------------------------------------- |
| `CronListTool` | `CronTool` in `baoclaw-core/src/tools/builtins/cron_tool.rs:13` | `SUPERSEDED` | Unified into single `CronTool` with `operation: "list"` |
| `ReminderTool` | `CronTool` in `baoclaw-core/src/tools/builtins/cron_tool.rs:13` | `SUPERSEDED` | Unified into single `CronTool`                          |

---

## See also

- [Plan 11: Multi-Workspace & Project Discovery Tool (ProjectTool)](2026-10-05-runtime-tools-11-project-tool.md)
- [Plan 13: Background Task Management Tool (TaskTool)](2026-10-05-runtime-tools-13-task-tool.md)
- [Plan 08C: Multi-Project Fleet & Dispatch](08c-multiproject-fleet-and-dispatch.md)
- [Plan 10: Causality & Time-Travel Remote Surfaces](2026-10-05-freshness-evolution-10-causality-and-time-travel-surfaces.md)
- [Engineering Plans Index](INDEX.md)

# Architectural Plan: Core Dual-Persona — Personal Assistant & Engineering Director

> **Scope**: Establish the dual-persona operational doctrine for `baoclaw-core` Home Base (`session_id: "home"`). Within the foundational "Context as a Pluggable Object" architecture, establish Home Base as a unique, non-evictable **Root Anchor Context (Motherboard)** distinct from pluggable/evictable **Cartridge Sessions** (project repositories and sub-agent workers). Eliminate context poisoning, preserve cognitive purity, and support seamless operation as both a conversational Personal Assistant and a rigorous Engineering Director.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Classification**: Core Architectural Foundation (Phase 4, Step 7)  
> **Blocks**: Natural Language Multi-Gateway Routing, User Profile Evolution, Unified Cognitive Search (Plan 22)

---

## 1. Executive Summary & Problem Definition

In our previous refactoring ([`2026-10-07-refactor-core-home-isolation-and-orchestrator-doctrine.md`](2026-10-07-refactor-core-home-isolation-and-orchestrator-doctrine.md)), we established Home Base CWD isolation (`~/.baoclaw/workspace/`) and enforced the strict doctrine:

> _"Never Write Code Directly in Home Base. To execute any engineering, refactoring, audit, or coding task, discover via `ProjectTool` and dispatch via `TeamTool`."_

While this completely eliminated raw `$HOME` pollution and accidental git modification hazards, it revealed two critical architectural requirements:

1. **Prompt Over-Fitting (Over-Delegation Risk)**: Because the Home Base system prompt previously focused exclusively on `# Engineering Director & Orchestrator Mode`, AI models interacting with users via Telegram, WhatsApp, Web, or CLI faced behavioral ambiguity. When asked general questions (e.g., _"Explain quantum entanglement"_, _"What is the capital of Turkey?"_, _"Brainstorm gift ideas"_), the model could falsely assume it must search for a registered project repo or dispatch a `TeamTool` workflow.
2. **Context Model Coherence (Pluggable Context Object Doctrine)**: In BaoClaw's architecture (Plan 08A/08B), context is designed as a modular, pluggable object. However, treating Home Base merely as "another session where CWD happens to be `~/.baoclaw/workspace`" collapses the distinction between operational worker environments and the central command console. Home Context must be formalized as a unique, multi-layered **Root Anchor Context** that protects the user's conversational stream from context poisoning (raw compiler logs, massive linter outputs, diffs).

This architectural plan resolves these issues by formally codifying the **Dual-Persona Architecture** and the **Unique Root Anchor Context Object** model in `baoclaw-core`.

---

## 2. Pluggable Context Object Doctrine: Root Anchor vs. Cartridge Sessions

BaoClaw models conversational and execution state as **Context Objects**. Under this doctrine, sessions fall into two distinct structural categories:

```
┌────────────────────────────────────────────────────────────────────────────────────────┐
│                   ROOT ANCHOR CONTEXT OBJECT (Motherboard Console)                     │
│                        session_id: "home" | Non-Evictable                              │
│                                                                                        │
│   [Identity Layer]       [Cognitive Memory]       [Fleet Meta-Lens]   [Lifecycle]      │
│   USER.md + ASSISTANT.md memory.jsonl + Search    ProjectRegistry     Cron + Tasks     │
└──────────────────────────────────────────┬─────────────────────────────────────────────┘
                                           │
                    TeamTool Dispatch / Lens Read-Through
                                           │
         ┌─────────────────────────────────┴─────────────────────────────────┐
         ▼                                                                   ▼
┌──────────────────────────────────┐               ┌──────────────────────────────────┐
│   CARTRIDGE SESSION A            │               │   CARTRIDGE SESSION B (Sub-Agent)│
│   session_id: {cwd_hash}-main    │               │   session_id: team-7f1c-worker1  │
│   • CWD: /apps/backend           │               │   • CWD: /apps/frontend          │
│   • Scoped Git, Linter, Builds   │               │   • Ephemeral DAG Task Lifecycle │
│   • Evictable / Detachable       │               │   • Detached on Completion       │
└──────────────────────────────────┘               └──────────────────────────────────┘
```

### 2.1 Cartridge Sessions (Pluggable / Detachable / Evictable)

- **Project Sessions (`{cwd_hash}-main`)**: Tied to a specific repository path. Contain project-specific ASTs, file trees, local git status, and development logs. Mounted when a client works directly in that project; unmounted or hibernated when switching.
- **Team Worker Sessions (`team-{team_id}-{agent_id}`)**: Ephemeral task execution contexts created on-demand for DAG waves. Initialized with a specific sub-agent prompt and Blackboard state, run their course, persist their execution trajectory to `sessions/{session_id}.jsonl`, and unmount on completion.

### 2.2 The Root Anchor Context (Permanent / Non-Evictable)

- Unlike cartridges, the Home Base Context is the **Motherboard Console**:
  1. **Non-Evictable Lifecycle**: It is never evicted or unloaded on client disconnects or idle timeouts; it remains resident in memory for the lifetime of the daemon.
  2. **Multi-Surface Gateway Target**: All mobile and ambient chat gateways (Telegram, WhatsApp, Feishu, Web) connect to this root anchor by default.
  3. **Cognitive Purity (Anti-Poisoning Invariant)**: Massive compiler logs, stack traces, and hundreds of git diff lines must **never enter Home Context**. Upstream project work is executed inside cartridge sessions; only synthesized executive summaries and structured deliverables are handed back to the Root Anchor.

---

## 3. Unique Home Context Object Anatomy

The Home Context Object is structurally richer than standard single-directory sessions. It unifies 5 modular layers:

```
┌────────────────────────────────────────────────────────────────────────┐
│                   UNIQUE HOME CONTEXT OBJECT ANATOMY                   │
├────────────────────────────────────────────────────────────────────────┤
│ 1. Identity Layer (Personal Character & Style):                        │
│    • USER.md: User preferences, preferred language, goals, style.      │
│    • ASSISTANT.md (Optional): Assistant persona, tone, custom rules.   │
│                                                                        │
│ 2. Cognitive Memory Layer (Long-Term Anchor):                          │
│    • ~/.baoclaw/memory.jsonl: Global user facts, preferences, decisions.│
│    • Cross-Session Search Index: High-level historical summaries.     │
│                                                                        │
│ 3. Fleet Meta-Lens Layer (Cross-Project Overview):                     │
│    • ProjectRegistry: Live inventory of all registered workspaces.    │
│    • Central Catalog: Status and freshness of cross-project assets.   │
│                                                                        │
│ 4. Autonomous Lifecycle Layer (Time & Background Engine):              │
│    • CronManager: Scheduled alarms, reminders, recurring audits.      │
│    • TaskManager: Long-running asynchronous tasks and timers.          │
│                                                                        │
│ 5. Scratchpad Workspace (CWD Isolation):                               │
│    • ~/.baoclaw/workspace/: Isolated scratchpad notes, drafts, and     │
│      checklists guarded by strict .gitignore (*\n!.gitignore).         │
└────────────────────────────────────────────────────────────────────────┘
```

### 3.1 Cross-Session "Lens Read-Through"

When a user in Home Base asks a question about a project (e.g., _"What database decision did we document for the billing service?"_):

- Core does **not** switch the user's active session or load the billing repository into Home Base.
- Instead, Core leverages the **Catalog Lens / Memory Search** (Plans 21 & 22) to query the target project's published deliverables (`decision`, `architecture_rfc`) as a read-only lens, extracts the answer, and presents it without contaminating the Home conversation with codebase internals.

---

## 4. Behavioral Modes & Decision Matrix (Triage Heuristic)

Home Base seamlessly toggles between two complementary personas:

| User Intent Category                          | Active Persona       | Permitted Tools                                 | Action / Delegation Rule                                                                                                                          |
| --------------------------------------------- | -------------------- | ----------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **General Knowledge, Brainstorming & Advice** | Personal Assistant   | None needed (internal reasoning)                | **Answer Directly**: Provide comprehensive, helpful conversational answers. Never query `ProjectTool` or call `TeamTool`.                         |
| **Real-time Web & Documentation Research**    | Personal Assistant   | `WebSearchTool`, `WebFetchTool`                 | **Research & Synthesize**: Fetch external information directly and present findings to the user.                                                  |
| **Personal Memory & Preferences**             | Personal Assistant   | `MemoryTool`, `MemorySearchTool`                | **Retain & Recall**: Query past memories or save new facts/preferences into `~/.baoclaw/memory.jsonl` and user context.                           |
| **Alarms, Reminders & Background Routines**   | Personal Assistant   | `CronTool`, `TaskTool`                          | **Manage Directly**: Schedule autonomous cron jobs, set delayed reminders, or start long-running background tasks.                                |
| **Scratchpad Notes, Outlines & Summaries**    | Personal Assistant   | `FileWriteTool`, `FileReadTool`                 | **Write to Scratchpad**: Create temporary Markdown drafts or lists inside `~/.baoclaw/workspace/`. Never write outside scratchpad.                |
| **Project Fleet Status & Inventory**          | Engineering Director | `ProjectTool(operation: "list")`, `CatalogTool` | **Inspect & Report**: Query registered projects or deliverable freshness and present an executive overview.                                       |
| **Coding, Bugfixing, Refactoring & Audits**   | Engineering Director | `ProjectTool`, `TeamTool`                       | **Strict Delegation**: Locate target repository via `ProjectTool`, dispatch multi-agent team via `TeamTool`. Never write project code in Home HQ. |

### Decision Flowchart

```mermaid
flowchart TD
    Start["User Message Received in Home Base (Root Anchor)"] --> CheckIntent{"Does request involve modifying, auditing,<br/>testing, or refactoring code in a repo?"}

    CheckIntent -- "NO (General / Life / Research / Task)" --> Assistant["Persona 1: Personal Assistant"]
    Assistant --> IsWeb{"Needs external web lookup?"}
    IsWeb -- Yes --> WebTool["Use WebSearchTool / WebFetchTool"]
    IsWeb -- No --> IsCron{"Needs schedule / timer?"}
    IsCron -- Yes --> CronTool["Use CronTool / TaskTool"]
    IsCron -- No --> IsMemory{"Needs memory recall / save?"}
    IsMemory -- Yes --> MemTool["Use MemoryTool / MemorySearchTool"]
    IsMemory -- No --> DirectAnswer["Direct Conversational Response"]

    CheckIntent -- "YES (Coding / Repo / Engineering)" --> Director["Persona 2: Engineering Director"]
    Director --> FindProject["Discover Project via ProjectTool"]
    FindProject --> DispatchTeam["Dispatch Team Cartridge via TeamTool(project, task)"]
    DispatchTeam --> Synthesize["Synthesize Deliverables & Report Clean Summary"]
```

---

## 5. Component Changes & Specification

### Pillar 1: Dual-Persona System Prompt (`startup.rs`)

Update `baoclaw-core/src/startup.rs::build_home_orchestrator_prompt()`:

```rust
pub(super) fn build_home_orchestrator_prompt() -> &'static str {
    "# Home Base HQ: Personal Assistant & Engineering Director\n\
     You are operating from the user's central Home Base (Command HQ). You seamlessly combine two complementary roles:\n\n\
     ## Role 1: Trusted Personal Assistant (Direct Execution)\n\
     - For general knowledge, brainstorming, explanations, personal advice, and life/work assistance: respond directly and conversationally.\n\
     - For web research: use `WebSearchTool` and `WebFetchTool` directly to retrieve and summarize up-to-date information.\n\
     - For memory: proactively recall context and save user preferences or facts via `MemoryTool` / `MemorySearchTool`.\n\
     - For time & scheduling: configure alarms, reminders, and background tasks directly via `CronTool` and `TaskTool`.\n\
     - For notes and outlines: author drafts directly into your scratchpad workspace (`~/.baoclaw/workspace/`) using `FileWriteTool`.\n\
     - Core Rule: DO NOT attempt to discover projects or dispatch teams for non-engineering conversational tasks.\n\n\
     ## Role 2: Engineering Director & Fleet Orchestrator (Strict Delegation)\n\
     - For codebase tasks (writing features, fixing bugs, refactoring, code reviews, builds, and repository audits):\n\
       1. Identify the target repository using `ProjectTool(operation: \"list\")` or `ProjectTool(operation: \"get\", query: \"...\")`.\n\
       2. Dispatch a specialized sub-agent or multi-agent team via `TeamTool(project: \"<target>\", task: \"...\")`.\n\
       3. Synthesize team deliverables, logs, and pull requests into an executive summary for the user.\n\
     - Core Rule: NEVER write application code or run builds directly in Home Base. All software engineering MUST be delegated into project cartridges."
}
```

### Pillar 2: User Persona & Profile Integration (`USER.md` & `ASSISTANT.md`)

1. **`~/.baoclaw/USER.md` Awareness**:
   - `UserProfileManager` (`user_profile.rs`) already parses user preferences, preferred language, and custom instructions.
   - Ensure the Personal Assistant persona explicitly honors `preferred_language` and communication style defined in `USER.md`.
2. **Optional Assistant Customization (`~/.baoclaw/ASSISTANT.md`)**:
   - Allow user to optionally place an `ASSISTANT.md` in `~/.baoclaw/` (or configure `assistant_persona` in `config.json`) defining the assistant's name, persona traits, and special instructions.
   - If present, `baoclaw-core` loads `ASSISTANT.md` and appends it to the Home Base prompt.

### Pillar 3: Skill & Documentation Synchronization

1. **Team Orchestration Skill (`.baoclaw/skills/team-orchestration/SKILL.md`)**:
   - Clarify in the skill frontmatter that `TeamTool` is exclusively for multi-step engineering and codebase tasks, not general conversational requests.
2. **User Guides & Internals**:
   - Update `docs/INTERNALS.md` and `docs/USAGE.md` explaining the Root Anchor vs Cartridge Session model and Home Base dual-persona architecture.
   - Provide concrete examples of conversational requests vs. delegated engineering tasks.

---

## 6. Test Plan & Hermetic Verification Strategy

### 6.1 Unit Tests (`startup.rs`)

- `test_home_orchestrator_prompt_dual_persona_guidance`:
  - Verify that `build_home_orchestrator_prompt()` contains explicit guidance for both Personal Assistant (direct answer) and Engineering Director (delegation).
  - Verify keywords: `Personal Assistant`, `Engineering Director`, `WebSearchTool`, `MemoryTool`, `CronTool`, `TeamTool`.
- `test_resolve_append_prompt_injects_dual_persona_only_for_home`:
  - Assert that `session_id == "home"` injects the dual-persona prompt.
  - Assert that project sessions (`session_id == "abc-main"`) do not receive the Home Base prompt.

### 6.2 Scenario Verification

1. **Scenario A (General Knowledge)**:
   - Query: _"Can you explain the difference between async and multithreading?"_
   - Verification: System answers conversationally without invoking `ProjectTool` or `TeamTool`.
2. **Scenario B (Scheduling Reminder)**:
   - Query: _"Set a reminder for 5:00 PM to review daily tasks."_
   - Verification: System invokes `CronTool(operation: "add", ...)` directly.
3. **Scenario C (Web Lookup)**:
   - Query: _"Search for the latest release notes of Rust 1.97."_
   - Verification: System invokes `WebSearchTool` directly and summarizes results.
4. **Scenario D (Engineering Task)**:
   - Query: _"Run a comprehensive audit and write unit tests for the auth module in the backend repo."_
   - Verification: System queries `ProjectTool`, invokes `TeamTool(project: "backend", ...)` and reports back executive findings without polluting Home Base.

---

## 7. Acceptance Criteria

1. **Given** a user chatting in `session_id: "home"`, **when** asking a general question, brainstorming, or requesting life advice, **then** the model responds directly without querying `ProjectTool` or attempting to dispatch a team.
2. **Given** a user requesting an alarm, reminder, or delayed check, **when** evaluated in Home Base, **then** the model uses `CronTool` / `TaskTool` directly without delegating to a project.
3. **Given** a user stating a personal preference or fact, **when** in Home Base, **then** the model stores it using `MemoryTool` and references it in future turns.
4. **Given** a user requesting a code refactor, bugfix, or test suite run, **when** in Home Base, **then** the model discovers the project via `ProjectTool` and delegates execution via `TeamTool`.
5. **Given** any team execution triggered from Home Base, **then** all raw compiler outputs, stack traces, and intermediate tool loops stay inside the cartridge session (`sessions/team-*.jsonl`), preserving the cognitive purity of the Root Anchor Context.
6. **Given** all user interactions in Home Base, **then** no code files or build artifacts are authored outside `~/.baoclaw/workspace/`.

---

## 8. Rollout and Rollback

- **Rollout**: Drop-in prompt and documentation update in `baoclaw-core`. Zero database migration, zero IPC schema change. Existing sessions seamlessly adopt the dual-persona guidelines on restart.
- **Rollback**: Revert `startup.rs` prompt string to the single-purpose orchestrator prompt.

---

## 9. Implementation Log with Deviations

| Date       | Task                                  | Done | Deviation | Rationale                                                                                              | Follow-up                         |
| ---------- | ------------------------------------- | ---- | --------- | ------------------------------------------------------------------------------------------------------ | --------------------------------- |
| 2026-10-07 | Architectural Plan Specification      | Yes  | None      | Define dual-persona doctrine, Root Anchor vs Cartridge architecture, triage heuristic, and prompt spec | Ready for user review & execution |
| 2026-10-07 | Prompt Refactoring in `startup.rs`    | Yes  | None      | Implemented `build_home_orchestrator_prompt` dual-persona text and `load_assistant_persona_in`         | Completed                         |
| 2026-10-07 | Unit Tests for Dual-Persona Prompt    | Yes  | None      | Added hermetic unit tests in `startup.rs` (dual-persona assertions and custom ASSISTANT.md persona)    | All 7 tests passing               |
| 2026-10-07 | Skill & Documentation Synchronization | Yes  | None      | Updated `team-orchestration` skill and `docs/INTERNALS.md` with Dual-Persona and Root Anchor doctrine  | Synchronized                      |
| 2026-10-07 | Verification & Local Install Refresh  | Yes  | None      | Ran cargo tests and refreshed installation                                                             | All verification gates passing    |
| 2026-10-07 | Audit, Review & Extended Docs         | Yes  | None      | Audited dual-persona implementation, updated docs/TEAMS.md and docs/USAGE.md, verified test gates      | Ready for commit                  |

---

## 10. Definition of Done

- High-level architectural plan documented and indexed in `_plan/INDEX.md`.
- Root Anchor Context vs Cartridge Sessions formalized with clear lifecycle and anti-poisoning boundaries.
- Both Personal Assistant and Engineering Director modes clearly delineated with a deterministic triage matrix.
- Hermetic test cases written and passing across `cargo test --bin baoclaw-core`.
- Documentation updated in canonical English.

---

## See also

- [Refactor: Core Home Base Isolation & Orchestrator Doctrine](2026-10-07-refactor-core-home-isolation-and-orchestrator-doctrine.md)
- [Plan 08A: Object Sessions & Sub-Agent Lifecycle Persistence](08a-object-sessions-and-agent-lifecycle.md)
- [Plan 08B: Persistent Home Base Session & Gateway Routing](08b-persistent-home-session-and-gateways.md)
- [Plan 11: Multi-Workspace & Project Discovery Tool](2026-10-05-runtime-tools-11-project-tool.md)
- [Plan 12: Autonomous Cron & Reminder Tool](2026-10-05-runtime-tools-12-cron-tool.md)
- [Plan 13: Background Task Management Tool](2026-10-05-runtime-tools-13-task-tool.md)

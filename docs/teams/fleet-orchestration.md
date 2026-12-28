# Multi-Project Fleet Orchestration

[Home](../../README.md) > [teams](./README.md) > **Multi-Project Fleet Orchestration**

## Contents

- [6. Multi-Project Fleet Orchestration & Natural Language Dispatch](#6-multi-project-fleet-orchestration--natural-language-dispatch)
- [6.1 Dispatch Targeting via `TeamTool`](#61-dispatch-targeting-via-teamtool)
- [Home Base Dispatch Guard & Dual-Persona Triage](#home-base-dispatch-guard--dual-persona-triage)
- [6.2 Autonomous Project Discovery via `ProjectTool`](#62-autonomous-project-discovery-via-projecttool)
- [6.3 Concurrent Polyrepo Execution](#63-concurrent-polyrepo-execution)
- [6.4 Chat Surface Fleet Oversight](#64-chat-surface-fleet-oversight)

## 6. Multi-Project Fleet Orchestration & Natural Language Dispatch

Kervan allows autonomous teams to be dispatched across registered projects from any session — including the central **Home HQ** session (`session: home`).

### 6.1 Dispatch Targeting via `TeamTool`

The built-in `TeamTool` exposes an optional `project` parameter that accepts:

- A registered project ID (or prefix, e.g. `p1`, `a1b2`)
- A repository directory basename (e.g. `backend`, `web`)
- An absolute or canonical filesystem path (e.g. `/home/user/code/backend`)
- A project description substring (case-insensitive)

When `project` is provided, `TeamTool` resolves the repository via `ProjectRegistry`:

1. Sets `target_cwd` for all sub-agents in the team.
2. Isolates sub-agent tool execution within that repository's directory and git boundary.
3. Automatically attaches a project-local `MemoryStore` (`<repo>/.kervan/memory.jsonl`) so project knowledge remains hermetically partitioned.

#### Home Base Dispatch Guard & Dual-Persona Triage

In Home Base (`session: home`), Core operates in a Dual-Persona capacity (Personal Assistant + Engineering Director). `TeamTool` is reserved exclusively for software engineering, repository audits, and codebase tasks. Non-engineering requests (general Q&A, web research, personal memory, scheduling) are handled directly in Home Base without invoking `TeamTool`.

When `TeamTool` is invoked from the Home Base session (`session: home` or scratchpad workspace `~/.kervan/workspace/`) without an explicit `project` parameter:

- **Single Registered Project:** If exactly 1 project is registered in `ProjectRegistry`, `TeamTool` auto-targets it with an informational notice, avoiding failure on single-project workstations.
- **Multiple or Zero Registered Projects:** If 0 or >1 projects exist in the registry, `TeamTool` fails fast with an actionable error prompting the orchestrator to inspect registered workspaces via `ProjectTool(operation: "list")` and specify `project: "<target>"`.

### 6.2 Autonomous Project Discovery via `ProjectTool`

Before dispatching a sub-agent team to another project or in the Home HQ session, the autonomous agent can discover registered projects and their directory paths using `ProjectTool` (aliases: `projects`, `workspace`, `ProjectListTool`):

- **List all projects**: `ProjectTool(operation: "list")`
- **Find project by name/prefix/description**: `ProjectTool(operation: "get", query: "backend")`
- **Register new workspace**: `ProjectTool(operation: "register", cwd: "/home/user/new-service", description: "New Microservice")`
- **Update description**: `ProjectTool(operation: "update", project_id: "p1", description: "Updated Description")`
- **Unregister a project (state only)**: `ProjectTool(operation: "remove", project_id: "p1")` — removes the registry entry; the directory on disk is never touched, and removal is refused while a team is active for that workspace.

Both `list` and `get` operations are read-only (`is_read_only = true`, `is_concurrency_safe = true`), allowing headless engines, background tasks, and sub-agents to inspect workspace topologies without interactive permission blocks.

### 6.3 Concurrent Polyrepo Execution

Multiple teams can run concurrently across different repositories:

```text
Team team-8a1c: Running in /home/user/backend (mode: parallel, 3 agents)
Team team-3f9d: Running in /home/user/web (mode: dag, 2 agents)
```

Each team operates with:

- Independent working directory contexts
- Non-interfering git indexes and branch states
- Independent token, cost, and lifecycle event streams
- Isolated project memory partitions

### 6.4 Chat Surface Fleet Oversight

Use `/projects` (or `/project`) to monitor background teams across the entire fleet:

```text
/project list
```

Output:

```text
📂 Registered Projects (2)

1. backend (/home/user/backend) — ⏳ Active Team (team-8a1c)
   Core API server
2. web (/home/user/web) — 🟢 Idle
   Web frontend

Use /project focus <id|index> to switch, or /project status <id|index> for details.
```

To deeply inspect a project and its active/recent teams:

```text
/project status backend
```

---

Previous: [Pre-Built Team Templates](built-in-templates.md) | [Index](./README.md) | Next: [Fix-Loop Skills](fix-loop-skills.md)

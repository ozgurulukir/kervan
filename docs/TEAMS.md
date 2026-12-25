# Multi-Agent Team Orchestration (kervan-team)

Kervan provides a hybrid multi-agent team orchestration system designed for high-concurrency,
directed acyclic graph (DAG) workflows, and interactive human-in-the-loop oversight.
Teams can execute complex, multi-stage engineering tasks across parallel waves, sequential steps,
or dependency graphs.

---

## 1. Overview

A Kervan team coordinates multiple specialized sub-agents toward a shared objective.
Execution operates in one of three modes:

- **Parallel**: Executes independent sub-agents concurrently.
- **Sequence**: Chains sub-agents in a strict linear pipeline where each agent consumes output from the previous one.
- **DAG**: Schedules sub-agents according to dependency graphs, executing agents in topological waves with parallel branch execution.

### 1.1 Upstream Context Propagation

In **DAG mode**, whenever an agent declares dependencies on upstream agents (`"dependencies": ["dep1", "dep2"]`), the execution engine automatically collects the completed upstream agents' textual reports and prepends them to the dependent agent's prompt under an `# Upstream Agent Results` section:

```markdown
# Upstream Agent Results

## [dep1] (Static Analyzer)

<Structured findings from dep1>

## [dep2] (Dependency Auditor)

<Structured findings from dep2>
```

This guarantees that downstream synthesis, triage, or verification agents receive direct, structured context from preceding waves once the listed `dependencies` are declared, without manual message piping.

```mermaid
flowchart TD
    subgraph W0["Wave 0 (Parallel Roots)"]
        Scanner["Static Scanner\n(analyzer)"]
        DepCheck["Dependency Auditor\n(auditor)"]
    end

    subgraph W1["Wave 1 (Synthesis)"]
        Reviewer["Security Reviewer\n(synthesizer)"]
    end

    subgraph W2["Wave 2 (Verification)"]
        Fixer["Patch Verifier\n(verifier)"]
    end

    Scanner --> Reviewer
    DepCheck --> Reviewer
    Reviewer --> Fixer
```

---

## 2. Team Architecture

Teams run under the resident Kervan daemon (`kervan-core`) and stream live lifecycle events
to connected clients (CLI, Gateways, and the `kervan-team` Cockpit).

```mermaid
flowchart LR
    Client["kervan-team CLI / Cockpit\nOR Chat Gateways"]
    Socket["Unix Domain Socket\n(JSON-RPC 2.0 NDJSON)"]
    Daemon["Kervan Daemon\n(TeamExecutor)"]
    Gate["CheckpointGate\n(Human-in-the-Loop)"]
    Agents["Isolated Sub-Agents\n(Headless Engine Kit)"]

    Client <-->|teamSpawnAndRun / teamSubscribe| Socket
    Socket <--> Daemon
    Daemon --> Gate
    Gate --> Agents
    Agents -->|team/* streaming events| Daemon
```

### 2.1 State Sharing & Checkpoint Gates

- **Shared State**: Sub-agents access and mutate a structured `SharedState` map across waves.
- **Checkpoint Gates**: In step-by-step mode (`--step`), execution pauses after each wave, allowing humans to inspect outputs, inject state overrides, or abort before subsequent waves run.

---

## 3. The `kervan-team` Developer Workbench & Cockpit

`kervan-team` operates in two modes:

1. **Developer Workbench (Offline)**: Validates DAG definitions, matches natural-language intents, and renders DOT graphs without requiring the daemon.
2. **Live Cockpit**: Connects to the running Kervan daemon over IPC, streams live progress, and provides interactive checkpoint review.

### 3.1 Command Reference

| Command                                                                          | Mode           | Description                                                                                                                                                                                                          |
| -------------------------------------------------------------------------------- | -------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `kervan-team match "<query>"`                                                    | Offline        | Matches natural language queries to pre-registered DAG templates                                                                                                                                                     |
| `kervan-team repl`                                                               | Offline        | Launches an interactive natural language intent matching REPL                                                                                                                                                        |
| `kervan-team validate <dag.json>`                                                | Offline        | Verifies DAG cycles, prints topological order, waves, and critical path                                                                                                                                              |
| `kervan-team dot <dag.json>`                                                     | Offline        | Exports the DAG in Graphviz DOT format                                                                                                                                                                               |
| `kervan-team run <dag.json\|prompt> [--step] [-o\|--output <path>] [--if-stale]` | Live / Hybrid  | Spawns and executes a team on the daemon; with `--if-stale`, skips execution if deliverables are already fresh. Fails loudly (exit 1) when the team reports failure or the daemon connection drops before completion |
| `kervan-team attach <team-id>`                                                   | Live           | Attaches the live cockpit to an actively running team on the daemon (same fail-loud completion semantics)                                                                                                            |
| `kervan-team catalog list [--category <cat>] [--stale-only] [--at <spec>]`       | Live / Hybrid  | Lists indexed artifacts, skills, prompts, plugins, and memories with status badges (🟢 Fresh, 🟡 Expired, 🔴 Stale)                                                                                                  |
| `kervan-team catalog inspect <urn\|path> [--at <spec>] [--json]`                 | Live / Hybrid  | Inspects full provenance, hashes, model, and metadata for a specific catalog entry (supports time-travel via `--at`)                                                                                                 |
| `kervan-team catalog history <urn\|path> [--at <spec>] [--json]`                 | Offline / Live | Lists event evolution history for an entry with sequence numbers, timestamps, and causation IDs                                                                                                                      |
| `kervan-team catalog why <urn\|path> [--at <spec>] [--json]`                     | Offline / Live | Traces backward causal invalidation graph to explain why an entry is stale, isolating the root cause                                                                                                                 |
| `kervan-team catalog status <urn\|path>`                                         | Live / Hybrid  | Evaluates real-time staleness status (Git commit deltas, dirty files, TTL, hash integrity)                                                                                                                           |
| `kervan-team catalog sync [--category <cat>]`                                    | Live / Hybrid  | Runs incremental discovery and sync across ecosystem layers (Artifacts, Skills, Prompts, Plugins, Memory)                                                                                                            |
| `kervan-team catalog prune [--keep <N>] [--older-than <duration>] [--dry-run]`   | Live / Hybrid  | Cleans up historical deliverables according to retention policy and compacts catalog index (unknown flags rejected; `--keep` requires a number; per-directory errors counted, reported, and fail the command)        |
| `kervan-team decisions list [--project <slug>] [--category <cat>] [--json]`      | Offline / Live | Lists architectural decisions extracted from deliverables into project memory                                                                                                                                        |
| `kervan-team catalog extract-decisions <urn\|path> [--project <slug>]`           | Offline / Live | Parses and backfills architectural decisions from a deliverable into memory on demand (fail-closed flags; reports created/updated/skipped/rejected/failed counts)                                                    |

### 3.2 Offline DAG Validation Example

`kervan-team` automatically resolves DAG filenames from `$KERVAN_HOME/fixtures/`, `~/.kervan/fixtures/`, or relative workspace paths:

```bash
kervan-team validate software_audit_dag.json
```

Output:

```text
═══ DAG: Software Audit & Vulnerability Triage ═══
Task: Comprehensive security review and remediation planning
  Agents: 3
  Budget: $5.00 | 50000 tokens | 600s timeout
✅ DAG structure valid — no cycles, all dependencies satisfied.

📋 Execution order (topological):
  1. static-analyzer (root)
  2. dependency-checker (root)
  3. lead-auditor ← static-analyzer, dependency-checker

🌊 Execution waves:
  Wave 0 (parallel): static-analyzer, dependency-checker
  Wave 1 (sequential): lead-auditor

🔴 Critical path: static-analyzer → lead-auditor
```

### 3.3 Visualizing DAG with Graphviz

```bash
kervan-team dot software_audit_dag.json | dot -Tpng -o workflow.png
```

### 3.4 Live Cockpit & Interactive Checkpoints

Run a DAG workflow with step-by-step verification:

```bash
kervan-team run software_audit_dag.json --step
```

During execution, the live cockpit displays wave progress and per-agent indicators:

```text
╔══════════════════════════════════════════════════════════════╗
║  🚀 Kervan Team Cockpit: team-7f1c8b3e (dag)
║  Agents: 3 | Total Waves: 2
╚══════════════════════════════════════════════════════════════╝

🌊 Wave 0 started ⠋ [static-analyzer, dependency-checker]
  ├─ [static-analyzer] ⏳ running (turn 1 | tool: Bash)
  ├─ [dependency-checker] ⏳ running (turn 1)
  ├─ [dependency-checker] ✅ Done (320 tokens, 1100ms)
  ├─ [static-analyzer] ✅ Done (840 tokens, 2400ms)
🏁 Wave 0 finished (2450ms)

⏸️  Wave 0 completed. Paused for review.

[C] Continue | [I] Inspect agent outputs | [S] Inject SharedState | [A] Abort
Choice >
```

**Checkpoint Options:**

- `C` (or Enter): Continues execution to the next wave.
- `I`: Pretty-prints the intermediate state and agent outputs produced so far.
- `S`: Prompts for JSON state to inject into `SharedState` before continuing.
- `A`: Aborts execution immediately.

### 3.5 Smart Rebuild & Freshness Gates (`--if-stale`)

Kervan includes a multi-axis Freshness Engine that prevents redundant execution of expensive agent workflows:

```bash
kervan-team run software_audit_dag.json --if-stale
```

In autonomous agent calls via `TeamTool`:

```json
{
  "task": "Audit authentication security boundaries",
  "template": "software_audit",
  "if_stale": true,
  "deliverables": ["out/AUDIT_REPORT.html"]
}
```

If the target deliverables (e.g. `out/AUDIT_REPORT.html`) are already up-to-date with current Git commits, working tree state, and SHA-256 hashes, execution is bypassed immediately without consuming tokens:

```text
⚡ Deliverable is fresh. Skipping execution.
   Cached deliverable: out/AUDIT_REPORT.html
```

When connected to a running daemon (`catalog.reactive = true`), freshness evaluation uses the in-memory `FreshnessProjection` with Red-Green caching and Salsa early cutoff, resolving warm status checks in $\mathcal{O}(1)$ time (< 1 ms) without disk I/O.

To inspect an artifact or URN's staleness details directly:

```bash
kervan-team catalog status out/AUDIT_REPORT.html
```

Or via `CatalogTool`:

```json
{
  "action": "status",
  "path": "out/AUDIT_REPORT.html"
}
```

#### Cross-Project Queries & Dispatch Cataloging

Each registered workspace owns its own catalog store (`<project>/.kervan/catalog-events.db`). `CatalogTool` reaches beyond the local store in two ways:

- `project: "<slug>"` routes the whole query to that registered project's store (freshness evaluated against the project's workspace root). Takes precedence over `cross_project` when both are given.
- `cross_project: true` fans the query out over every registered project's store and labels each result with its serving `project` slug. Cross-project `search` defaults to 20 results; `list` is unbounded like the local action.

```json
{
  "action": "search",
  "query": "jwt authentication verifier",
  "category": "artifact",
  "cross_project": true,
  "hybrid": true
}
```

Passing `hybrid: true` (or enabling `catalog.search.enabled` in configuration) activates the fleet-wide hybrid semantic search engine (combining Okapi BM25 token matching with 128-dimensional dense vector similarity via Reciprocal Rank Fusion), prioritizing fresh deliverables (`🟢 Fresh`) over stale ones (`🔴 Stale`).

#### 3.6.1 Unified Cognitive & Deliverable Discovery (`UnifiedSearchTool`)

Autonomous sub-agents and lead synthesizers can search across both cognitive memory (facts, preferences, architectural ADR decisions, and episodic incidents) and physical catalog deliverables in a single step using `UnifiedSearchTool` (`unified_search` / `omni_search`):

```json
{
  "query": "authentication bearer token verifier",
  "scope": "all",
  "cross_project": true
}
```

Matches are tagged with badges (`[DECISION]`, `[INCIDENT]`, `[DELIVERABLE]`, `[FACT]`, `[PREFERENCE]`) and deliverable freshness indicators (`🟢 Fresh` / `🔴 Stale`). Local memory matches receive a decay recall boost, while foreign project reads are strictly read-only. Operators can execute `/find <query> [--scope ...]` in the CLI and across all chat gateways.

When a team is dispatched with `project: "<slug>"`, deliverables declared via `output_file` are cataloged in the **target project's** store (not the dispatching workspace's), so the target project can query its own deliverables back via `CatalogTool`, `if_stale`, and `required_deliverables`. Deliverable URNs are minted with the target's registry slug, so `get`/`status`/`history`/`why` by URN resolve to the target store from any workspace. The `required_deliverables` and `if_stale` gates consult the target project's store for the duration of the dispatch.

### 3.7 Auto-Decision Memory Extraction from Deliverables

When a sub-agent team authors design documents, ADRs, or RFCs, the daemon automatically harvests architectural decisions directly into `MemoryStore` under `category: "decision"` with provenance `source: "deliverable:<urn>"`:

```bash
# List all architectural decisions for a project:
kervan-team decisions list [--project <slug>] [--category decision] [--json]

# Manually extract decisions from an existing deliverable or URN:
kervan-team catalog extract-decisions docs/adr/0001-record-architecture.md [--dry-run]
```

Unknown flags and stray positional arguments fail closed — a typo'd `--dryrun` is rejected with the accepted-flag list instead of silently running the real persist — and the command reports truthful persistence outcomes (`created` / `updated` / `skipped`, plus `rejected` / `failed` when any decision did not land in memory). Value-taking flags refuse another flag as their value (`--project --dry-run` errors out instead of eating `--dry-run` and falling back to the default memory store). The ✓ glyph appears only when something actually persisted: a zero-persist run that still parsed decisions shows ⚠️, and when decision extraction is disabled in memory config the command says so explicitly instead of printing an unexplained "Persisted 0".

Sub-agents in subsequent waves or future team sessions can query these decisions directly via `MemorySearchTool(category: "decision")`.

### 3.4 Episodic Invalidation & Staleness Cases

When upstream deliverables change across project boundaries or when an agent encounters verification errors against stale dependencies, the engine records episodic incident cases directly into `MemoryStore`:

- **Upstream Breakages (`[STALENESS-CASE]`)**: Invalidation chains are traced via `CausalityGraph` (e.g. `shared-sdk:types.d.ts -> auth-service:token.rs -> web-client:api.ts`).
- **Task Verification Failures (`[INCIDENT]`)**: If a sub-agent task fails while dependent deliverables are marked `is_dirty` or Red in freshness projection, the incident captures the error trace and generates a recommended mitigation.
- **Flap Dampening**: An internal `IncidentFlapFilter` enforces a cooldown window to prevent flapping or repeated logging during transient dirty states.

### 3.8 Ephemeral Git Worktree Team Workspaces

When executing parallel waves, multi-agent DAGs, or sequence chains, parallel workers can run into filesystem conflicts, concurrent compiler lockups (`cargo build`, `npm run build`), or dirty working tree collisions. Kervan provides **Ephemeral Git Worktree Isolation** to sandbox concurrent sub-agents:

```json
{
  "name": "Full-Stack Feature Team",
  "mode": "dag",
  "isolate_worktrees": true,
  "git_merge_strategy": "commit",
  "git_author": {
    "name": "Alex Developer",
    "email": "alex@example.com"
  },
  "agents": [
    {
      "id": "backend_engineer",
      "name": "Backend Engineer",
      "prompt": "Implement database schema in src/db/...",
      "dependencies": []
    },
    {
      "id": "frontend_engineer",
      "name": "Frontend Engineer",
      "prompt": "Implement React views in src/ui/...",
      "dependencies": []
    }
  ]
}
```

#### Configuration Knobs:

- **`isolate_worktrees`** (`bool`, default `false`): Enables physical worktree sandboxing for parallel tasks. Isolated teams may still dispatch affinity-pinned agents to mesh peers: the executing node materializes an ephemeral git worktree of its local clone of the same project (matched by slug), so each host keeps its own branch-level isolation. The executing node gates inbound dispatch structurally (#412): the caller's pinned trust tier must be `Director` or above, and the requested project must pass the executing node's tenant boundary (`MeshPeer::allows_project`, which fails closed for freshly pinned peers until `allowed_projects` is scoped in `mesh_peers.json`).
- **`git_merge_strategy`** (`"commit"` | `"squash"`, default `"commit"`):
  - `"commit"`: Merges completed task branches into the working branch via fast-forward or 3-way merge commit.
  - `"squash"`: Stages all worktree modifications into the working tree and index (`git merge --squash`) without creating a commit, preserving user staging ownership for interactive review and custom commit messaging.
- **`git_author`** (`{ name, email }`, optional):
  - **Inherit User Config (Default)**: If omitted, the engine automatically inherits your existing git identity from `git config user.name` and `git config user.email` (local or global), ensuring that subsequent `git push` commands attribute commits to your account.
  - **Custom Bot Override**: When specified, commits are authored under the provided name and email (e.g. for bot tracking in team environments).
  - **Fallback**: Only falls back to `Kervan SubAgent <subagent@kervan.local>` if git identity is entirely unconfigured.

#### Isolation Architecture:

1. **Per-Agent Sandboxing**: For each agent in a parallel wave, `WorktreeManager` allocates a detached worktree under `.kervan/worktrees/<team_id>-<agent_id>/` branched from `HEAD`. Sequence-mode teams get the same contract (#641): each local agent runs in its own worktree, and a completed agent's commits merge into the target branch immediately after it finishes — with the default `commit` merge strategy (`squash` only stages into the host index, so the next agent does not see it as committed work) — before the next agent's worktree is branched, so agent N+1 sees agent N's committed work; the end-of-chain sweep harvests only skipped/aborted leftovers — and an unresolvable target fails loudly at pre-flight instead of silently running unisolated. Agent identifiers are sanitized with a digest of the original when characters are replaced, so two ids that differ only in punctuation (`reviewer:1` vs `reviewer_1`) cannot collide on one worktree path or branch.
2. **Tool Jail**: Sub-agent tool executions (`BashTool`, `FileWriteTool`, `FileEditTool`) run inside the agent's dedicated worktree directory as `cwd`.
3. **Hermetic Task Commits**: On task success, uncommitted deliverables and modifications are committed using the resolved author identity. If the commit itself fails (hook refusal, lock contention, signing failure), the agent fails loudly and the worktree is preserved with all uncommitted work intact — it is never silently reported as success.
4. **Wave Barrier Atomic Integration**:
   - At wave completion, branches are sequentially merged into the base branch.
   - Zero-side-effect pre-flight checks (`git merge-tree --write-tree`) verify 3-way merges completely in memory before touching the main branch.
   - If clean, the merge is applied to the target branch (or squashed into staging if `"squash"` is selected).
   - If conflicts arise, the main repository remains completely untouched (zero conflict markers). The worktree is preserved for operator inspection, and the task fails with detailed diagnostic lists of conflicted files.
   - **Preserved means preserved**: a worktree is torn down only after its work is provably merged (or the agent produced no work). Conflicted, failed, or otherwise unmerged worktrees survive the run — and `cleanup_orphans` keeps any worktree branch whose commits are not reachable from another branch, plus any checkout with uncommitted changes.
5. **Orphan Cleanup**: On startup, `WorktreeManager::cleanup_orphans` scans `.kervan/worktrees/` and removes only stale, already-merged residue from crashed sessions. Worktrees with unmerged commits or uncommitted changes are preserved (with a warning), so "preserved for inspection" survives daemon restarts.

---

## 4. Gateway Slash Commands (`/team`)

All chat surfaces (Telegram, WhatsApp, Feishu, Web, and CLI) support `/team` slash commands:

### 4.1 `/team list`

Lists active and stored teams with status and resource usage.

```text
/team list
```

### 4.2 `/team run <task | [mode] [count] [task]>`

Spawns and executes a team directly from chat.

```text
/team run parallel 3 Audit auth and security boundaries
```

### 4.3 `/team status <team-id>`

Renders an interactive status card showing wave completion, agent statuses, tokens, and cost.

```text
/team status team-7f1c8b3e
```

### 4.4 `/team results <team-id>`

Per-agent status, result text, tokens and cost; also works for in-flight teams. Available on the CLI REPL and on gateway surfaces via the shared command bridge (web, Feishu, WhatsApp); Telegram pending its bridge migration.

```text
/team results team-7f1c8b3e
```

### 4.5 `/team abort <team-id>`

Stops execution of an active team.

```text
/team abort team-7f1c8b3e
```

### 4.6 `/team pause <team-id>` and `/team resume <team-id>`

Pause takes effect at the next agent checkpoint (in-flight agents finish
their current step); resume continues a paused team. Both work like the CLI
REPL forms.

```text
/team pause team-7f1c8b3e
/team resume team-7f1c8b3e
```

### 4.7 `/catalog`

Inspect and list assets from the central catalog:

- `/catalog` or `/catalog list [category]` — List indexed items across ecosystem layers.
- `/catalog search <query>` — Search catalog entries matching query string.
- `/catalog status <urn|path>` — Inspect real-time freshness and staleness details.
- `/catalog inspect <urn|path>` — View deep provenance, hashes, model, and metadata.
- `/catalog history <urn|path> [--at <spec>]` — View event evolution and causation ID history (supports time-travel via `--at`).
- `/catalog why <urn|path> [--at <spec>]` — Trace backward causal invalidation graph to isolate root cause (supports time-travel via `--at`).

---

## 5. DAG Workflow Template Schema

DAG workflows are defined in JSON files matching the `AgentTeam` schema:

```json
{
  "id": "code-review-dag",
  "name": "Full Stack Code Review",
  "mode": "dag",
  "created_at": "2026-09-11T00:00:00Z",
  "task": "Perform automated code quality and security review",
  "budget": {
    "max_cost_usd": 2.0,
    "max_tokens": 30000,
    "max_time_secs": 300
  },
  "agents": [
    {
      "id": "linter",
      "role": "Linter & Style Inspector",
      "prompt": "Run cargo clippy and report style violations.",
      "tools": ["Shell", "Read"],
      "allowed_tools": ["Shell", "Read"],
      "max_turns": 10,
      "dependencies": []
    },
    {
      "id": "test-runner",
      "role": "Hermetic Test Verifier",
      "prompt": "Run the test suite and check for flaky tests.",
      "tools": ["Shell"],
      "allowed_tools": ["Shell"],
      "max_turns": 15,
      "dependencies": []
    },
    {
      "id": "summarizer",
      "role": "Lead Reviewer",
      "prompt": "Synthesize results from linter and test-runner into a PR review.",
      "tools": ["Read"],
      "allowed_tools": ["Read"],
      "max_turns": 5,
      "dependencies": ["linter", "test-runner"]
    }
  ]
}
```

### 5.1 Per-Agent Policy & Artifact Deliverable Controls

Each agent within a team can independently declare execution boundaries and artifact outputs:

- `allowed_tools`: An array of tool names or aliases allowed for this sub-agent (all unlisted tools are blocked).
- `max_turns`: Cap on the maximum query loop turns allocated to this specific sub-agent.
- `max_tokens`: Token cap for this sub-agent, overriding the team-level limit (use for cheap recon agents; leave unset for tool-heavy work).
- `timeout_secs`: Wall-clock timeout in seconds for this sub-agent, overriding the team-level timeout.
- `output_file`: Relative destination file within the team's working directory (`cwd`) where the sub-agent's deliverable will be saved automatically upon successful completion. If the agent writes that path itself (FileWrite/FileEdit), the harvest never overwrites it — the final message is skipped with an `ArtifactConflict` warning.

#### Sub-Agent Budgets & Timeouts

Per-agent limits are configurable in `~/.kervan/config.json` (read at
daemon startup) and overridable per TeamTool call:

| Knob                         | Default | Meaning                                                                                                                                                                                           |
| ---------------------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `teams.max_tokens_per_agent` | unset   | Token cap per sub-agent. Unset by default: a tight cap (e.g. 50k) kills tool-heavy agents mid-recon before they produce any work. Turns, cost, and the timeout still bound execution.             |
| `teams.max_cost_per_agent`   | `5.0`   | Cost cap in USD per sub-agent. A runaway guard, not a spend target: $1 cut real work off mid-task (a sub-agent can pass $1 before it commits anything), so the team total is meant to bind first. |
| `teams.agent_timeout_secs`   | `900`   | Wall-clock timeout per sub-agent — sized for test suites and builds, not just single tool calls.                                                                                                  |
| `teams.default_turn_limit`   | `50`    | Baseline per-agent turn cap (one turn = one model round-trip; recon alone costs ~5). Intentionally loose: the cost cap and timeout are the real safety bounds.                                    |
| `teams.max_total_budget_usd` | `50.0`  | Team-total cost ceiling. Kept above `max_subagents_per_team × max_cost_per_agent` so a fully-staffed team is limited per agent, not by the shared pot.                                            |

A TeamTool call can override these per call with the top-level `policy`
object (keys left out inherit the config; unknown keys fail validation).
A `policy.max_cost_per_agent` override may raise the per-agent cap but is
clamped to `teams.max_total_budget_usd` — one agent must not out-spend
the whole team. Per-agent `max_tokens` / `timeout_secs` must be at least
1; zero values fail validation instead of killing the agent at its first
budget check.

```json
{
  "task": "Fix the flaky test and run the suite",
  "mode": "parallel",
  "agents": [{ "id": "fixer", "prompt": "..." }],
  "policy": { "max_tokens_per_agent": 250000, "agent_timeout_secs": 1800 },
  "max_turns": 30
}
```

**Budget exhaustion & telemetry.** When an agent reaches a budget, the
query loop grants one grace turn whose final answer is a structured
handoff (files touched, exact remaining steps, findings to keep). The
agent's entry in the team result is then marked `budget_exhausted: true`,
and the TeamTool output lists those agent ids under
`budget_exhausted_agents` so orchestrators can re-dispatch surgically
instead of blind. The agent's final spend (including its cost) is
recorded in the team totals even on the failure path. While an agent
runs, `system_warning` events announce 50% / 75% / 90% crossings of its
token and cost budgets: the `kervan-team` cockpit and the `team.execute`
IPC stream surface them as agent progress lines, and a TeamTool run
collects them into a "Budget Pressure During Run" section of its output
(and `budget_warnings` in the structured data).

Timeout and in-flight budget enforcement (#1185): when a team hits its wall-clock deadline, the coordinator aborts every still-registered agent engine directly before reporting timeout — dropping the mode future alone would leave detached query loops running. Registrations are keyed by the #1093 run generation, so a fixed-id re-run neither aborts nor unregisters another run's engines. The pre-spawn gate also counts cost reserved by in-flight agents (their per-agent upper bound), so a burst of concurrent spawns cannot overshoot the team cap by the parallelism factor; each agent's recorded spend consumes its own reservation, so the same cost is never counted as both reservation and spend. Later-wave worktrees branch from the pre-merge base; a conflict caused by that stale base is a scheduling condition, not agent failure.

Team-level caps (`max_cost_usd` / `max_tokens` on the team budget) are
enforced live, not just at close: a shared per-run spend ledger is
updated from each agent's authoritative usage (and its partials on
abort/timeout), every spawn is denied once a cap is met, and each agent
stops at its next turn boundary with `budget_exceeded` when the shared
spend trips. Teams created without a budget inherit
`teams.max_total_budget_usd` (default $50) as a cost-only cap — an
explicit team budget always wins. At close, the executor emits ONE
`task.completed` rollup line (agent `team-rollup`: agents count, token
total, cost, wall duration, per-agent detail) so every terminal path —
including timeouts and operator aborts — is accounted; the
`teams.telemetry_emit` knob (default `true`) gates that rollup only,
never the per-agent feed events; a team can also opt out of its own rollup
(`AgentTeam::without_rollup`), which the fixture dispatcher does for its
one-agent wrapper teams — their spend is already `fixture.run.end` plus the
agent's line, so no wrapper rollup is written. Both lines carry the same
cost, so summing every `task.completed` line double counts an orchestrated
team run —
[Cost rollups and double counting](SMARTUI.md#cost-rollups-and-double-counting)
has the aggregation rule and the verification check.

#### Sub-Agent System Prompt (`teams.lean_subagent_context`)

Sub-agents are leaf executors (they cannot delegate), so inheriting the
main agent's full append prompt — the complete skills registry plus the
team-orchestration guidance block — is dead weight on every sub-agent
turn. With `teams.lean_subagent_context: true` (the default, #141), a
spawned sub-agent instead receives a lean append prompt built by
`load_skills_for_prompt_lean`: a names-only skill list (one
`- name (source)` line per skill; full instructions stay one `Skill` tool
call away), without the team guidance. Selection
lives in `executor.rs::select_subagent_append_prompt`. Set the knob to
`false` to restore exact full prompt inheritance. It is read at daemon
startup — changing it requires a restart.

```json
{
  "teams": {
    "enabled": true,
    "lean_subagent_context": false
  }
}
```

#### Sub-Agent Tool Permissions (`teams.tool_permissions`)

Team sub-agents run headless: there is no human to answer a permission
prompt, so by default every non-read-only tool call that needs approval is
denied immediately (fail-closed). The `teams.tool_permissions` knob in
`~/.kervan/config.json` controls what sub-agents may do beyond that.
It is read at daemon startup — changing it requires a restart.

| Value       | Behavior                                                                                                                                                                                                                                                                                                                                                                           |
| ----------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `read_only` | Default. Mutating tools (Shell, FileWrite, FileEdit, TodoWriteTool, …) are denied even when `permissions.always_allow_rules` covers them, because sub-agent tool contexts resolve no rules. Read-only tools work.                                                                                                                                                                  |
| `inherit`   | Sub-agent tool calls resolve against the daemon's **live** permission state: `permissions.always_allow_rules` / `always_deny_rules`, plus the granted search/write directories including mid-session "Always allow" grants. A call not covered by any rule is denied immediately (never a prompt, never a timeout stall).                                                          |
| `bypass`    | Everything not matched by an `always_deny_rules` rule is allowed. `always_ask` rules are skipped. The snapshot is taken at startup, and the daemon's own session mode is untouched; being a copy, it does not see runtime rule changes (use `inherit` for live state). The out-of-cwd write boundary (`permissions.additional_write_dirs`) still applies at the tools' validators. |

```json
{
  "teams": {
    "enabled": true,
    "tool_permissions": "inherit",
    "auto_grant_worktree_root": true
  }
}
```

**Worktree scope (`teams.auto_grant_worktree_root`, default `false`, #1332):**
opt-in runtime grant of each sub-agent's own worktree root. Effective only
when `tool_permissions` is `inherit` or `bypass` and the agent's cwd differs
(canonically) from the team's launch cwd — in team dispatch that is an
isolated local worktree, since a remote-dispatched agent's worktree is
created on the peer host and its local cwd stays the launch cwd (so it is
never scoped). The agent's headless permission bridge is then derived per
agent with the canonical worktree root appended to fresh read/write grant
cells, so `FileRead`/`FileWrite`/`FileEdit`/`Glob`/`Grep`/`NotebookEditTool`
work inside that worktree with no prompt and no shell fallback. The grant is
per-agent and runtime-only (the daemon-wide lists and `config.json` are
untouched; the interactive session and sibling agents inherit nothing), and
`path_deny`, state-root protection, deny rules and explicit `always_ask_rules`
stay authoritative; paths outside the worktree and non-path mutating tools
(e.g. `Shell`) keep failing closed. `read_only` never creates a scoped
bridge. Requires a daemon restart to take effect.

With `inherit`, the user's existing allow rules (for example
`Shell → *`, `FileWrite`, `FileEdit`, `TodoWriteTool`) apply to team workers
exactly as they do to the interactive main session — dispatching an
autonomous fix-it team into a registered project no longer dies at its
first mutating tool call. Combined with `teams.isolate_worktrees`, the
blast radius stays limited to ephemeral worktrees. Boundary extension
(out-of-cwd reads/writes beyond the configured dirs) always requires an
interactive decision and remains impossible for sub-agents in every mode.

**Background tasks inherit the same bridge (#1087):** `TaskTool` starts
(`operation: "start"`, and their `on_completion` wake follow-ups) used to
run with the kit's permission bridge stripped out, so every mutating call
failed closed even under `inherit` and the work fell back to the
interactive session. They now carry the kit's headless bridge like team
sub-agents: the operator's allow rules apply, and an Ask no rule covers
still fails closed immediately (never a prompt, never a stall). The
shared cron/wake runner inherits the same bridge for the same reason:
scheduled jobs and wake follow-ups resolve the operator's allow rules,
and an uncovered Ask still fails closed immediately — a headless bridge
never parks on a prompt nobody can answer.

**Headless toolbelt seeds (#164):** a headless engine cannot answer an Ask,
so a tool its harness mandates (e.g. `mailbox` on fixture runs) was denied
even under `inherit` when no interactive grant had ever covered it. When
the fixture loop is enabled, the toolbelt names declared by the loaded
fixtures are seeded at startup as runtime-only allow rules on the
sub-agents' headless manager — restricted to the headless-safe list
(`mailbox`, which carries its own security stack: WireScrubber DLP,
receiver-side tier gate, 256 KiB cap). The seeds never reach the
interactive session (it still prompts), are never written to config, and
deny rules stay authoritative. See [Permissions](PERMISSIONS.md) for the
full scoping rules.

#### Automatic Artifact Persistence & Optimistic Concurrency

Sub-agents in headless teams run with mutating tools restricted to ensure hermetic execution (relaxable per `teams.tool_permissions` above). To deliver tangible artifacts (e.g. audit reports, architecture summaries, HTML documents) safely under concurrency and crash scenarios:

1. Agents define `"output_file": "out/AUDIT_REPORT.html"` in the DAG JSON, or specify `-o / --output <path>` in the CLI.
2. At agent task startup, `TeamExecutor` captures the deliverable's `base_version` from the event log for the stream `deliverable/<project_slug>/<pointer_rel_path>`.
3. Upon successful completion, `TeamExecutor` extracts clean deliverable content:
   - Fenced language blocks (e.g., ` ```html ... ``` ` or ` ```markdown ... ``` `) matching the target extension are extracted and stripped of markdown fences.
   - HTML document blocks (`<!DOCTYPE html>` or `<html>...</html>`) are extracted cleanly.
   - Plain text / markdown outputs are written directly.
4. Path traversal outside the team's `cwd` is strictly prohibited (e.g., `../../etc/passwd` is rejected and emits a `TeamEvent::Error`).
5. Deliverable persistence follows a strict 4-step atomic ordering:
   - **Step 1 (Atomic versioned write)**: `fs_atomic::write_atomic` writes the content into an immutable versioned file (e.g. `artifacts/<proj>_<branch>_<sha>_<agent>.<ext>`) via temp file + atomic rename, eliminating partial-read windows (defect G6).
   - **Step 2 (Conditional compare append)**: Calls `CatalogEventLog::append_if` with a `Compare` precondition asserting the stream is still at `base_version`.
     - _Identical content_: If the content hash matches the latest recorded version, returns `DeliverableOutcome::Unchanged` without appending a redundant event.
     - _Conflict resolution_: Evaluates `catalog.conflict_policy` (configured in `~/.kervan/config.json` or agent metadata):
       - `keep_both` (default): Preserves the newly written versioned file on disk for manual inspection, does not advance the pointer, and emits `TeamEvent::ArtifactConflict`.
       - `reject`: Removes the conflicting versioned file from disk and emits `TeamEvent::ArtifactConflict`.
       - `supersede`: Unconditionally appends the new version and advances the pointer.
   - **Step 3 (Atomic pointer swap)**: `fs_atomic::replace_symlink_atomic` creates a temporary symlink in the pointer's directory and atomically renames it over the target pointer (fallback to atomic copy on non-symlink environments). Readers never observe a missing pointer (defect G5).
   - **Step 4 (Event emission & catalog indexing)**: Registers the deliverable in `CatalogStore` with deterministic URN and full Git provenance, and broadcasts `TeamEvent::ArtifactSaved` over IPC to notify live cockpits and clients.
6. **Crash recovery & orphan GC**: `reconcile_pointers` runs automatically on daemon startup to repair pointers from committed SQLite events and garbage-collect uncommitted orphan files from crashes between step 1 and step 2.

### 5.2 Pre-Built Team Templates

When invoking teams via `TeamTool` (or `/team run`), several specialized templates are available out-of-the-box:

| Template        |   Mode   | Sub-Agents                       | Description                                                                       |
| :-------------- | :------: | :------------------------------- | :-------------------------------------------------------------------------------- |
| `code_review`   | Sequence | `scanner` → `reviewer`           | Static analysis followed by architectural and security review.                    |
| `audit`         | Sequence | `auditor` → `reporter`           | Security boundary vulnerability audit and executive report synthesis.             |
| `feature_impl`  | Sequence | `architect` → `coder` → `tester` | Architectural design, code implementation, and hermetic verification.             |
| `test_coverage` | Sequence | `runner` → `author`              | Test gap analysis followed by test case authoring and regression suite expansion. |

---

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

## 7. The Fix-Loop Skills

Three bundled domain skills split the loop by its entry point, with the
shared rules stated once in the contract skill (entries may restate a guard
for protective redundancy, but the contract text wins on any conflict) so
the two entries cannot drift apart:

- **`fix-loop`** (`.kervan/skills/fix-loop/SKILL.md`) — the shared contract,
  not a loop itself: the loop budget (`LOOP_BUDGET=until-all-solved` or a
  fixed round count, both bounded by an absolute ceiling of 10 rounds per
  issue/PR; headless runs default to 3), the smartui ask when the budget or
  entry is unspecified (web gateway `form`, plain question elsewhere, never
  in headless runs), verified issue/PR identity (resolve a `#NNNN` against
  GitHub before writing it into a branch, todo, comment, or PR title —
  #1162), the merge outcome (merge only on `VERDICT=APPROVE` with no
  `BLOCKING` and `TEAM_APPROVED=true`; nits only ⇒ `APPROVE_WITH_NITS`,
  comment, no merge), the stop rules, the todo-list queue state, the
  file-based result channel (verdicts travel as deliverable files; the
  2 000-char follow-up snippet is a pointer, not the payload), and the
  observability pointers for unattended runs (`live.jsonl` feed,
  `telemetryStats` origin splits, wake history).
- **`issue-fix-loop`** (`.kervan/skills/issue-fix-loop/SKILL.md`) — the queue
  entry: pick the next ready issue by dependency order (ready = its
  dependencies are closed or resolved in an open stacked PR), or — for an
  ad-hoc report with no issue yet — create the issue first and use the number
  GitHub returns. One issue (or one tightly-coupled group) per PR, each on a
  fresh branch named from the resolved number. The moment the PR opens,
  ownership hands off to `review-fix-loop` for the review rounds.
- **`review-fix-loop`** (`.kervan/skills/review-fix-loop/SKILL.md`) — the PR
  entry, for babysitting an existing PR: verify the PR and check out its own
  head branch, then rounds of verdict-read → fix-in-PR → re-review until
  `VERDICT=APPROVE` with no `BLOCKING` and `TEAM_APPROVED=true`, the budget
  exhausts, a stop rule fires, or a round produces no new information (the
  stall rule: stop and report instead of burning rounds re-reading the same
  verdict). This is authoring-side; the user `pr-review` skill instead
  evaluates other people's PRs and never merges.

All three are advertised via `DOMAIN_SKILL_HINTS` in `startup.rs`. An
`issue-fix-loop` run hands off to `review-fix-loop` the moment its PR opens;
the budget, the per-item round count (carried over, not reset), and the
queue state carry over.

## See also

- [Features & command reference](FEATURES.md)
- [Configuration reference](CONFIGURATION.md)
- [Engine internals](INTERNALS.md)
- [Usage guide](USAGE.md)

## Terminal bookkeeping (issue #1186)

The long-lived fixture executor retains terminal team snapshots for status readers but bounds them: every terminal close evicts the oldest completed/failed/aborted entries beyond `MAX_RETAINED_TERMINAL_TEAMS` through `remove_team`. A DAG task that panics returns a `JoinError` without its payload; the executor maps the task id back to its agent, transitions the node and agent to `Failed`, skips dependents, and persists the snapshot. The failed run no longer holds a parallelism slot or looks still-running to the stall sweep.

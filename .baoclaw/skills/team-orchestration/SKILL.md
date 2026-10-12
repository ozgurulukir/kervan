---
name: team-orchestration
description: Design, validate, and execute multi-agent DAG teams using TeamTool and the bao-team workbench.
---

# Multi-Agent Team Orchestration (`team-orchestration`)

This skill teaches the model how to architect, validate, and execute multi-agent teams using `TeamTool` (and the `bao-team` DAG engine). It covers when to delegate, how to structure dependency graphs, pass intermediate blackboard state, and enforce least-privilege tool access.

---

## 1. When to Use Teams vs Single Agents

Use this decision rubric to choose the optimal execution strategy:

| Strategy              | When to Choose                                                                                                                  | Tools / Method                                                                   |
| :-------------------- | :------------------------------------------------------------------------------------------------------------------------------ | :------------------------------------------------------------------------------- |
| **Direct Tool Calls** | Focused file edits, single greps/globs, executing a single unit test, quick user Q&A.                                           | `FileReadTool`, `FileEditTool`, `BashTool` directly.                             |
| **Single Sub-Agent**  | Scratchpad investigation, deep web research, or noisy exploratory operations that would pollute the main context window.        | `TeamTool` or `AgentTool` with `{"task": "..."}` or `{"prompt": "..."}`.         |
| **Parallel Team**     | Independent scans across multiple packages, concurrent lint/security sweeps, or analyzing distinct submodules simultaneously.   | `TeamTool` with `{"mode": "parallel", "agents": [...]}`.                         |
| **Sequential Team**   | Chained stages where each step strictly depends on the exact output of the prior step (e.g. Analyze → Plan → Code).             | `TeamTool` with `{"mode": "sequence", "agents": [...]}`.                         |
| **DAG Team**          | Multi-wave workflows with distinct phases (e.g. concurrent auditors in Wave 1, followed by an architect synthesizer in Wave 2). | `TeamTool` with `{"mode": "dag", "agents": [...]}` with explicit `dependencies`. |

---

## 2. Standard Archetypes & Templates

For common team archetypes, `TeamTool` provides pre-configured templates that can be invoked with a single `template` field.

### Archetype 1: Software Audit Team (`software_audit`)

A 2-wave DAG team that audits a codebase or feature across security, performance, and testing, then synthesizes a unified report:

- **Wave 1 (Parallel Analysis):**
  - `sec_auditor`: Audits authentication, input validation, secrets handling, and OWASP risks.
  - `perf_profiler`: Identifies async blocking, unbounded loops, allocation hot spots, and latency bottlenecks.
  - `qa_auditor`: Audits test coverage, missing edge cases, and regression assertions.
- **Wave 2 (Synthesis):**
  - `synthesizer` (depends on `sec_auditor`, `perf_profiler`, `qa_auditor`): Synthesizes all findings into a prioritized action plan.

**Invocation:**

```json
{
  "task": "Perform a comprehensive audit of the IPC transport and session layer.",
  "template": "software_audit"
}
```

### Archetype 2: Refactor Analysis Team (`refactor_analysis`)

A 2-stage sequential pipeline:

- **Stage 1 (`analyzer`):** Inspects existing types, call graphs, contracts, and affected files.
- **Stage 2 (`planner`):** Uses analyzer results to generate a step-by-step refactoring blueprint with rollback safeguards.

**Invocation:**

```json
{
  "task": "Refactor the session persistence layer to support streaming serialization.",
  "template": "refactor_analysis"
}
```

### Archetype 3: Test Coverage Team (`test_coverage`)

A 2-stage sequential testing pipeline:

- **Stage 1 (`runner`):** Analyzes existing test suites, executes tests, and identifies uncovered modules, critical edge cases, or regression gaps.
- **Stage 2 (`author`):** Reviews identified gaps and authors concrete unit and regression tests.

**Invocation:**

```json
{
  "task": "Improve test coverage for the memory store and transaction rollback logic.",
  "template": "test_coverage"
}
```

---

## 3. Custom DAG Team Specification

When custom workflows are needed, specify the exact team topology using `mode: "dag"` and the `agents` array.

### Top-Level Invocation Parameters

- `task` (string, required): The overall mission or objective.
- `mode` (string, optional): `"parallel"`, `"sequence"`, or `"dag"` (default: `"parallel"`).
- `project` (string, optional): Target project name registered in project registry or absolute workspace path (e.g. `"/home/user/Projects/my-app"`). When specified, the team executes inside that workspace with project-scoped memory.
  > **Home Base Orchestrator & Dual-Persona Rule:** When operating from Home Base (Command HQ / `~/.baoclaw/workspace/`), Core functions as both a Personal Assistant and Engineering Director. `TeamTool` is strictly reserved for software engineering, repository audits, bug fixes, refactoring, and code analysis. For general questions, web research, personal memory, reminders, or scratchpad drafting, Home Base handles requests directly without calling `TeamTool`. When delegating engineering tasks, always discover target projects via `ProjectTool(operation: "list")` and pass `project: "<target>"`. If `project` is omitted from Home Base:
  >
  > - **1 project registered:** Auto-targets that single project.
  > - **Multiple or 0 projects registered:** Fails fast with an actionable error requiring explicit project selection.
- `template` (string, optional): Pre-configured archetype (`"software_audit"`, `"refactor_analysis"`, or `"test_coverage"`).
- `if_stale` (boolean, optional): When `true`, evaluates the freshness of all declared agent `output_file` deliverables against the event-sourced catalog before execution. If all outputs are fresh on disk, the run is safely skipped to conserve token budget.
- `isolate_worktrees` (boolean, optional): When `true`, sandboxes parallel sub-agents into physical ephemeral Git worktrees under `.baoclaw/worktrees/`, isolating working directory state, test runs, and builds. Merges branches atomically at wave barriers.
- `git_merge_strategy` (string, optional): Wave barrier merge strategy: `"commit"` (default; fast-forward or 3-way merge commit) or `"squash"` (stages file modifications into working tree without creating a commit, preserving user staging ownership).
- `git_author` (object, optional): `{ "name": "...", "email": "..." }`. Overrides Git author identity for task and merge commits. By default, inherits the user's authentic identity from `git config user.name` / `user.email`.
- `max_turns` (integer, optional): Default turn limit per sub-agent (default: 10).
- `agents` (array of objects, optional): Required for custom DAGs and multi-agent pipelines.

### Schema Fields for Agents

- `id` (string, required): Unique identifier within the team (e.g. `"backend_scanner"`).
- `role` (string, optional): Descriptive human-readable role (e.g. `"Backend Security Scanner"`).
- `prompt` (string, required): Specific instructions and goals for this agent.
- `output_file` (string, optional): Target file path for the agent's deliverable (e.g. `"docs/history/AUDIT_REPORT.html"`). Persisted atomically and registered in the central asset catalog with W3C PROV lineage.
- `dependencies` (array of strings, optional): List of `id`s of upstream agents that must complete before this agent runs (for DAG mode).
- `allowed_tools` (array of strings, optional): Tool whitelist for least-privilege scoping (e.g. `["FileReadTool", "GrepTool"]`).
- `max_turns` (integer, optional): Per-agent turn limit (overrides top-level default).

### Custom DAG Example: Multi-Wave Code Audit with Synthesis

```json
{
  "task": "Perform a security, performance, and QA audit of the backend service, then synthesize actionable findings.",
  "mode": "dag",
  "project": "/path/to/target/project",
  "agents": [
    {
      "id": "sec_auditor",
      "role": "Security Auditor",
      "prompt": "Audit src/ for secrets, injection, and auth bugs. Return prioritized findings.",
      "allowed_tools": ["FileReadTool", "GrepTool"]
    },
    {
      "id": "perf_profiler",
      "role": "Performance Profiler",
      "prompt": "Profile async I/O bottlenecks and memory hotspots in src/. Return findings.",
      "allowed_tools": ["FileReadTool", "GrepTool"]
    },
    {
      "id": "qa_auditor",
      "role": "QA Auditor",
      "prompt": "Evaluate test coverage gaps across critical paths in src/. Return findings.",
      "allowed_tools": ["FileReadTool", "GrepTool"]
    },
    {
      "id": "synthesizer",
      "role": "Lead Architect",
      "dependencies": ["sec_auditor", "perf_profiler", "qa_auditor"],
      "prompt": "You are the synthesis lead. Review upstream findings (in your context under # Upstream Agent Results) and create an executive action plan.",
      "allowed_tools": ["FileReadTool"]
    }
  ]
}
```

---

## 4. Shared Blackboard & Inter-Agent Communication

Agents communicate through a shared blackboard state (`SharedState`). Downstream agents automatically receive upstream results in their context prompt:

1. **Automatic Context Injection:**
   In DAG mode, when an agent's dependencies complete, `TeamExecutor` automatically appends all upstream dependency findings to the downstream agent's prompt:
   ```markdown
   # Upstream Agent Results

   ## [sec_auditor] (Security Auditor)

   <result text>

   ## [perf_profiler] (Performance Profiler)

   <result text>
   ```
2. **Structured Outputs:**
   Sub-agents should conclude their response with structured markdown (findings tables, file:line citations).
3. **Synthesis Role:**
   Downstream synthesizers should reference and cite upstream findings by agent ID/role rather than repeating initial discoveries.

---

## 5. Least Privilege & Safety Guardrails

To prevent sub-agents from damaging the workspace or runaway resource usage:

1. **Read-Only Scoping:**
   Give analysis/auditing agents only read-only tools:
   `"allowed_tools": ["FileReadTool", "GlobTool", "GrepTool"]`
2. **Anti-Forkbomb Guarantee:**
   Sub-agents are never equipped with `TeamTool` or `AgentTool`. Sub-agents cannot recursively spawn new sub-agent teams.
3. **Budget & Turn Bounds:**
   Each team respects `TeamsConfig::max_total_budget_usd` and `TeamsConfig::default_turn_limit`. Sub-agents reaching turn limits fail closed without burning further API credits.

---

## 6. Deliverable Freshness & Central Catalog Integration

Sub-agent teams integrate directly with BaoClaw's event-sourced asset catalog (`CatalogTool`):

1. **Pre-flight Freshness Gates:**
   Before invoking an expensive DAG workflow, check whether prior deliverables are already up-to-date:

   ```json
   {
     "action": "status",
     "path": "docs/history/AUDIT_REPORT.html"
   }
   ```

   Or pass `"if_stale": true` directly to `TeamTool`. If all output deliverables are fresh, the team execution skips safely.

2. **Root-Cause Invalidation (`why`):**
   When an output deliverable is reported `STALE`, diagnose the root cause:

   ```json
   {
     "action": "why",
     "path": "docs/history/AUDIT_REPORT.html"
   }
   ```

   This returns the exact W3C PROV causal chain: which source files changed, which git commit invalidated it, and which upstream tasks must be re-run.

3. **Time-Travel & Historical Replay:**
   Inspect how a deliverable evolved across past sequences using `action: "history"` or inspect state at a specific historical sequence using `"at": "<seq>"`.

4. **Fleet-Wide Hybrid Semantic Discovery (`search` with `hybrid: true`):**
   Discover deliverables across projects by natural language intent or technical identifiers:

   ```json
   {
     "action": "search",
     "query": "authentication bearer token verifier",
     "cross_project": true,
     "hybrid": true
   }
   ```

   Combines Okapi BM25 token matching with 128-dim dense vector cosine similarity via Reciprocal Rank Fusion (RRF), automatically boosting fresh deliverables (`🟢 Fresh`) over stale ones (`🔴 Stale`).

5. **Unified Cognitive & Deliverable Discovery (`UnifiedSearchTool`):**
   Search across both cognitive memory (facts, preferences, architectural ADR decisions, and episodic incidents) and fleet catalog deliverables in a single step:

   ```json
   {
     "query": "authentication bearer token verifier",
     "scope": "all",
     "cross_project": true
   }
   ```

   Faceted filters: `"all"` (default), `"memory"`, `"deliverable"`, `"decision"`, `"incident"`. Results are tagged with badges: `[DECISION]`, `[INCIDENT]`, `[DELIVERABLE]`, `[FACT]`, `[PREFERENCE]`. Local memory matches receive recall boosts; foreign project reads are strictly read-only.

---

## 7. CLI Workbench: `bao-team`

The repository includes a dedicated CLI tool, `bao-team` (globally installed to `~/.local/bin/bao-team` and `~/.baoclaw/bin/bao-team`), for validating, visualizing, and executing team DAGs as well as inspecting catalog lineage:

### Common Commands

```bash
# Validate a team DAG JSON definition:
bao-team validate /path/to/dag.json

# Render a Graphviz DOT diagram of the DAG dependencies:
bao-team dot /path/to/dag.json

# Execute a team DAG directly from the command line:
bao-team run /path/to/dag.json

# Execute with freshness skipping (skip if output deliverables are already fresh):
bao-team run /path/to/dag.json --if-stale

# Inspect catalog deliverables and root-cause lineage:
bao-team catalog status docs/history/AUDIT_REPORT.html
bao-team catalog why docs/history/AUDIT_REPORT.html
bao-team catalog history docs/history/AUDIT_REPORT.html

# Query and inspect architectural decisions recorded in memory:
bao-team decisions list [--project <slug>] [--category decision] [--json]

# Manually extract decisions from a deliverable into memory:
bao-team catalog extract-decisions docs/adr/0001-event-store.md [--dry-run]
```

_(Note for source repository development: developers inside the repository can also use `cargo run --manifest-path baoclaw-core/Cargo.toml --bin bao-team -- <command>`.)_

---

## 8. Architectural Deliverable Standard (ADR/RFC Format & Auto-Decision Extraction)

When sub-agents author architectural documents, design specifications, ADRs, or RFCs, the daemon automatically extracts architectural decisions directly into `MemoryStore` under category `"decision"` with provenance `source: "deliverable:<urn>"`.

### 1. Document Format Conventions

To ensure deterministic decision extraction by the daemon's `DecisionExtractor`, sub-agents should adhere to either of these formats:

#### Format A: Standard ADR / RFC (MADR / Nygard Headers)

Use file paths such as `docs/adr/*.md`, `docs/rfcs/*.md`, `rfc-*.md`, or include frontmatter `type: adr`:

```markdown
# 0001: Use SQLite WAL for Event Store

## Context

We need durable event sourcing for the asset catalog that survives daemon restarts.

## Decision

We will use SQLite in WAL mode with a single writer connection and read-only query handles.

## Consequences

Mutations append to the event log; concurrent reads proceed without locking the write pipeline.
```

#### Format B: Synthesis & Executive Reports (`## Key Decisions`)

In multi-agent synthesis reports (such as audit reports or technical blueprints), provide a dedicated `## Key Decisions` section:

```markdown
## Key Decisions

- **Database Engine**: Adopt SQLite WAL for single-daemon transactional event logging.
- **IPC Protocol**: Retain JSON-RPC 2.0 over Unix domain sockets with newline framing.
```

### 2. Consuming Decisions Across Sessions

- **In Sub-Agent Workflows & Prompts**: Future agents can query decisions directly via `MemorySearchTool`:
  ```json
  {
    "query": "event store",
    "category": "decision"
  }
  ```
  The returned entries contain the full rationale and deliverable source provenance (`deliverable:urn:...`).
- **Via Operator CLI**:
  ```bash
  # List all architectural decisions for a project:
  bao-team decisions list [--project <slug>] [--category decision] [--json]

  # Manually extract decisions from an existing deliverable or URN:
  bao-team catalog extract-decisions docs/adr/0001-event-store.md [--dry-run]
  ```

---

## 9. Episodic Invalidation & Staleness Cases (`[STALENESS-CASE]` & `[INCIDENT]`)

When upstream deliverables in other modules or workspaces change, or when tasks fail verification against stale contracts, BaoClaw preserves historical context through structured episodic incident memories in `MemoryStore` under `category: "fact"` with high importance (`0.85`):

### 1. Incident Categories & Tags

- **`[STALENESS-CASE]`**: Upstream invalidations propagated via the event bus or `invalidate_recursive`. Captures:
  - Trigger URN & affected downstream URN
  - Propagation lineage via `CausalityGraph::describe_breakage_path`
  - Invalidation reason and mitigation steps
- **`[INCIDENT]`**: Task verification or build errors encountered by agents when dependent deliverables are dirty/stale. Captures:
  - Failed agent ID & task name
  - Stale input URNs triggering the failure
  - Diagnostic compiler/test error trace
  - Recommended mitigation to unblock the task

### 2. Querying Episodic Incidents

Agents diagnosing a build break or investigating whether a past failure occurred can query `MemorySearchTool`:

```json
{
  "query": "staleness web-client",
  "category": "fact"
}
```

```json
{
  "query": "incident worker-web-build",
  "category": "fact"
}
```

The daemon automatically applies flap filtering (cooldown deduplication), ensuring repeated failures or rapid invalidations do not pollute memory with redundant entries.

---

## 10. Ephemeral Git Worktree Team Workspaces (`isolate_worktrees`)

When orchestrating parallel agents or multi-wave DAG teams that perform filesystem modifications (e.g. parallel refactoring, independent sub-package feature development, concurrent test generation), sharing a single working directory causes dirty tree collisions, race conditions, and compiler lock contention (`cargo build`, `npm run build`).

Enable **Ephemeral Git Worktree Isolation** (`isolate_worktrees: true`) to give each agent a completely isolated physical worktree:

```json
{
  "task": "Develop backend storage engine and frontend dashboard in parallel.",
  "mode": "dag",
  "isolate_worktrees": true,
  "git_merge_strategy": "commit",
  "agents": [
    {
      "id": "backend_dev",
      "prompt": "Implement SQLite WAL event store in src/db/...",
      "dependencies": []
    },
    {
      "id": "frontend_dev",
      "prompt": "Implement React visualization components in src/ui/...",
      "dependencies": []
    }
  ]
}
```

### Key Capabilities & Invariants

1. **Physical Filesystem Sandboxing**:
   - Each parallel sub-agent is allocated a dedicated worktree under `.baoclaw/worktrees/<team_id>-<agent_id>/` branched from `HEAD`.
   - The sub-agent's tool context (`cwd`) is locked to this directory; all edits, bash scripts, builds, and tests run hermetically.
2. **Author Identity Inheritance (Safe for Public GitHub)**:
   - Commits inherit your authentic local/global Git identity (`git config user.name` and `git config user.email`) by default.
   - Pushing your branches to remote hosts (e.g. GitHub) will attribute commits directly to your genuine account rather than bot emails.
   - Custom tracking identities can be configured via `git_author: { name: "...", email: "..." }`.
3. **Merge Strategies & Staging Ownership**:
   - `"commit"` (default): Fast-forwards or creates a clean 3-way merge commit upon task completion.
   - `"squash"`: Stages all modifications directly into your working tree and index (`git merge --squash`) without committing, allowing you to inspect changes via `git diff` and author your own commit message.
4. **Zero-Side-Effect Pre-Flight Conflict Checking**:
   - Before touching your repository, `WorktreeManager` checks 3-way merges completely in memory via `git merge-tree`.
   - If a merge conflict occurs, the host repository remains 100% clean and untouched (zero conflict markers). The worktree is preserved on disk for inspection, and the task fails with actionable diagnostics.

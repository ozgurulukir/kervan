---

name: team-orchestration
description: Design, validate, and execute multi-agent DAG teams using TeamTool and the kervan-team workbench.
---

# Multi-Agent Team Orchestration (`team-orchestration`)

This skill teaches the model how to architect, validate, and execute multi-agent teams using `TeamTool` and the `kervan-team` DAG engine. It covers when to delegate, how to structure dependency graphs, pass intermediate blackboard state, and enforce least-privilege tool access.

---

## 1. When to Use Teams vs Single Agents

Use this decision rubric to choose the optimal execution strategy:

| Strategy              | When to Choose                                                                                                                  | Tools / Method                                                                   |
| :-------------------- | :------------------------------------------------------------------------------------------------------------------------------ | :------------------------------------------------------------------------------- |
| **Direct Tool Calls** | Focused file edits, single greps/globs, executing a single unit test, quick user Q&A.                                           | `FileReadTool`, `FileEditTool`, `Shell` directly.                                |
| **Single Sub-Agent**  | Scratchpad investigation, deep web research, or noisy exploratory operations that would pollute the main context window.        | `TeamTool` or `AgentTool` with `{"task": "..."}` or `{"prompt": "..."}`.         |
| **Parallel Team**     | Independent scans across multiple packages, concurrent lint/security sweeps, or analyzing distinct submodules simultaneously.   | `TeamTool` with `{"mode": "parallel", "agents": [...]}`.                         |
| **Sequential Team**   | Chained stages where each step strictly depends on the exact output of the prior step (e.g. Analyze → Plan → Code).             | `TeamTool` with `{"mode": "sequence", "agents": [...]}`.                         |
| **DAG Team**          | Multi-wave workflows with distinct phases (e.g. concurrent auditors in Wave 1, followed by an architect synthesizer in Wave 2). | `TeamTool` with `{"mode": "dag", "agents": [...]}` with explicit `dependencies`. |

---

## 2. Standard Archetypes & Templates

For common workflows, `TeamTool` provides pre-configured templates that can be invoked with a single `template` parameter:

### Archetype 1: Software Audit Team (`software_audit`)

A 2-wave DAG team that audits a codebase or feature across security, performance, and testing, then synthesizes a unified report:

- **Wave 1 (Parallel Analysis):** `sec_auditor`, `perf_profiler`, `qa_auditor`
- **Wave 2 (Synthesis):** `synthesizer` (depends on all Wave 1 auditors)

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

```json
{
  "task": "Refactor the session persistence layer to support streaming serialization.",
  "template": "refactor_analysis"
}
```

### Archetype 3: Test Coverage Team (`test_coverage`)

A 2-stage sequential testing pipeline:

- **Stage 1 (`runner`):** Analyzes test suites, executes tests, and identifies uncovered modules and edge cases.
- **Stage 2 (`author`):** Reviews identified gaps and authors concrete regression tests.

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
- `project` (string, optional): Target project name in project registry or absolute workspace path (e.g. `"/home/user/Projects/my-app"`). When specified, the team executes inside that workspace with project-scoped memory.
  > **Home Base Orchestrator Rule:** When operating from Home Base (Command HQ / `~/.kervan/workspace/`), `TeamTool` is strictly reserved for software engineering, repository audits, bug fixes, refactoring, and code analysis. General chat and research are handled directly. Always discover target projects via `ProjectTool(operation: "list")` and pass `project: "<target>"`.
- `template` (string, optional): Pre-configured archetype (`"software_audit"`, `"refactor_analysis"`, or `"test_coverage"`).
- `if_stale` (boolean, optional): Skip execution if target output deliverables are already fresh on disk. (See `catalog-lineage` skill).
- `isolate_worktrees` (boolean, optional): Allocate dedicated ephemeral Git worktree sandboxes per parallel sub-agent. (See `team-worktrees` skill).
- `git_merge_strategy` (string, optional): Wave barrier merge strategy: `"commit"` (default) or `"squash"`.
- `git_author` (object, optional): `{ "name": "...", "email": "..." }` identity override.
- `max_turns` (integer, optional): Default turn limit per sub-agent (default: 10).
- `agents` (array of objects, optional): Required for custom DAGs and multi-agent pipelines.

### Schema Fields for Agents

- `id` (string, required): Unique identifier within the team (e.g. `"sec_auditor"`).
- `role` (string, optional): Descriptive human-readable role (e.g. `"Security Auditor"`).
- `prompt` (string, required): Specific instructions and goals for this agent.
- `output_file` (string, optional): Target file path for deliverable (e.g. `"docs/history/AUDIT_REPORT.html"`). Persisted atomically and registered in the asset catalog with W3C PROV lineage; a path the agent already authored itself is never overwritten (the harvest skips it with an `ArtifactConflict` warning).
- `expects` (array of relative paths, optional): Files the agent must produce for its run to count as succeeded. Every declared path (this list plus `output_file` when set) must exist as a non-empty file under the agent's execution directory when it finishes; a missing or empty declared output fails the agent (and its DAG node) instead of reporting success with no output. Use it whenever a downstream node or an operator consumes the file from disk.
- `dependencies` (array of strings, optional): Upstream agent `id`s that must complete before this agent runs.
- `allowed_tools` (array of strings, optional): Tool whitelist for least-privilege scoping (e.g. `["FileReadTool", "GrepTool"]`).
- `max_turns` (integer, optional): Per-agent turn limit (overrides top-level default).
- `node_affinity` (string, optional): Target fleet mesh node URN/alias (e.g. `"gpu-box-01"`). (See `fleet-mesh` skill).
- `required_capabilities` (array of strings, optional): Required host capabilities (e.g. `["cuda", "gpu"]`).
- `deliverables` (array of relative paths, optional): Files the agent declares it will produce. On fleet-mesh remote dispatch they are published into the executing node's CAS store and returned as a verified `{path, urn, sha256}` manifest that the caller materializes locally; local runs ignore the list. (See `fleet-mesh` skill).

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
      "prompt": "Review upstream findings under # Upstream Agent Results and author an executive action plan.",
      "allowed_tools": ["FileReadTool"]
    }
  ]
}
```

---

## 4. Shared Blackboard & Inter-Agent Communication

Agents communicate through a shared blackboard state (`SharedState`). Downstream agents automatically receive upstream results in their context prompt:

1. **Automatic Context Injection:** When dependencies complete, `TeamExecutor` automatically appends upstream findings under `# Upstream Agent Results`.
2. **Structured Outputs:** Sub-agents should conclude their response with structured markdown (findings tables, file:line citations).
3. **Synthesis Role:** Downstream synthesizers should reference and cite upstream findings by agent ID/role rather than repeating initial discoveries.

---

## 5. Least Privilege & Safety Guardrails

1. **Read-Only Scoping:** Give analysis/auditing agents only read-only tools: `"allowed_tools": ["FileReadTool", "GlobTool", "GrepTool"]`.
2. **Anti-Forkbomb Guarantee:** Sub-agents are never equipped with `TeamTool` or `AgentTool`. Sub-agents cannot recursively spawn new sub-agent teams.
3. **Budget & Turn Bounds:** Each team respects `TeamsConfig::max_total_budget_usd` and `TeamsConfig::default_turn_limit`. Sub-agents reaching turn limits fail closed without burning further API credits.

---

## 6. CLI Workbench: `kervan-team`

The repository includes a dedicated CLI tool, `kervan-team` (installed to `~/.local/bin/kervan-team` and `~/.kervan/bin/kervan-team`):

```bash
# Validate a team DAG JSON definition:
kervan-team validate /path/to/dag.json

# Render a Graphviz DOT diagram of the DAG dependencies:
kervan-team dot /path/to/dag.json

# Execute a team DAG directly from the command line:
kervan-team run /path/to/dag.json

# Execute with freshness skipping:
kervan-team run /path/to/dag.json --if-stale
```

### DAG Spec File Contract (required fields)

A spec file passed to `kervan-team validate|dot|run` deserializes into the `AgentTeam` schema, then the DAG loader applies stricter rules. A spec that omits the fields below is rejected before any agent runs (each of these has cost a failed validate live):

- `mode` MUST be `"dag"` — the DAG loader only accepts DAG mode; any other value (including the `TeamTool`-valid `"parallel"`/`"sequence"`) fails with `Expected mode 'dag'`.
- `created_at` is REQUIRED — a plain ISO-8601 string with no default; a spec missing it fails at parse with a missing-field error naming `created_at`.
- `status` defaults to `"pending"` — include it (`"pending"` before a run) for an explicit, diff-friendly spec.
- `id` and `task` are required by the schema itself.

Per-agent fleet fields (`node_affinity`, `required_capabilities`, `fallback_local`, `deliverables`) ride the same serde path — see `fleet-mesh` §7.7 for a live-pass template. Every route threads `deliverables` into CAS publication: spec FILES and `teamSpawnAndRun` team objects deserialize it directly, and the interactive `TeamTool` parser copies inline `agents[].deliverables` into the same `SubAgent` field (#222), so a remote dispatch publishes and registers the manifest identically on all three routes. Paths are caller-declared relative paths; an absent or empty list means no publication.

---

## 7. Related Modular Domain Skills

For deep domain patterns, load the focused companion skills:

- **`team-worktrees`**: Ephemeral Git worktree isolation (`isolate_worktrees: true`), in-memory `git merge-tree` conflict pre-flight checks, and merge strategies (`commit` vs `squash`).
- **`catalog-lineage`**: Event-sourced asset catalog (`CatalogTool`), deliverable freshness gates (`if_stale`), W3C PROV root-cause staleness diagnosis (`why`), and episodic incidents.
- **`fleet-mesh`**: Distributed multi-host task dispatch (`node_affinity`, `required_capabilities`), Operator Consent Gate, distributed abort (Stream 0x07), and federated omni-search over Stream 0x08.
- **`fix-loop`**: The shared loop contract — loop budget (`until-all-solved` bounded by a 10-round-per-item ceiling, or a fixed count), smartui ask-before-start, verified issue/PR identity, merge outcome (`TEAM_APPROVED=true`), and stop rules. Consumed by the two entry skills below.
- **`issue-fix-loop`**: The queue entry — next ready issue by dependency order (or create the issue first for an ad-hoc report), one issue per PR, hands off to `review-fix-loop` the moment the PR opens.
- **`review-fix-loop`**: The PR entry — drive an existing PR through verdict-read → fix-in-PR → re-review rounds until `APPROVE` + `TEAM_APPROVED=true` or a stop rule fires.

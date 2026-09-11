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

---

## 3. Custom DAG Team Specification

When custom workflows are needed, specify the exact team topology using `mode: "dag"` and the `agents` array.

### Schema Fields for Agents:

- `id` (string, required): Unique identifier within the team (e.g. `"backend_scanner"`).
- `role` (string, optional): Descriptive human-readable role (e.g. `"Backend Security Scanner"`).
- `prompt` (string, required): Specific instructions and goals for this agent.
- `dependencies` (array of strings, optional): List of `id`s of upstream agents that must complete before this agent runs.
- `allowed_tools` (array of strings, optional): Tool whitelist for least-privilege scoping (e.g. `["FileReadTool", "GrepTool"]`).
- `max_turns` (integer, optional): Per-agent turn limit (defaults to config limit).

### Custom DAG Example: Bug Hunter & Root Cause Analysis

```json
{
  "task": "Investigate connection timeout in WebSocket gateway during burst traffic",
  "mode": "dag",
  "agents": [
    {
      "id": "log_miner",
      "role": "Log & Telemetry Miner",
      "prompt": "Inspect gateway logs and error traces around timeout events. Extract timestamps, error codes, and connection counts.",
      "allowed_tools": ["FileReadTool", "GrepTool"]
    },
    {
      "id": "code_auditor",
      "role": "Gateway Concurrency Auditor",
      "prompt": "Review WebSocket connection pool, buffer sizing, and backpressure handling in `gateways/web/src/`.",
      "allowed_tools": ["FileReadTool", "GrepTool"]
    },
    {
      "id": "root_cause_solver",
      "role": "Lead Debugger",
      "dependencies": ["log_miner", "code_auditor"],
      "prompt": "Correlate telemetry findings with code mechanisms to determine root cause and draft a minimal fix.",
      "allowed_tools": ["FileReadTool", "FileEditTool", "BashTool"]
    }
  ]
}
```

---

## 4. Shared Blackboard & Inter-Agent Communication

Agents communicate through a shared blackboard state (`SharedState`). Downstream agents automatically receive upstream results in their context prompt:

1. **Structured Outputs:**
   Sub-agents should conclude their response with a structured summary (e.g. markdown headers or JSON block).
2. **Context Injection:**
   In DAG and sequential modes, `TeamExecutor` automatically injects upstream results into downstream agents' initial messages under `# Upstream Agent Results`.
3. **Data Passing Guidelines:**
   - Keep findings concise and specific (file paths, line numbers, error traces).
   - Downstream agents should cite upstream findings rather than re-discovering the same facts.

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

## 6. CLI Workbench: `bao-team`

The repository includes a dedicated CLI tool, `bao-team`, for validating, visualizing, and executing team DAGs from the terminal or shell scripts.

### Common Commands:

```bash
# Validate a team DAG JSON definition:
cargo run --bin bao-team -- validate /path/to/dag.json

# Render a Graphviz DOT diagram of the DAG dependencies:
cargo run --bin bao-team -- dot /path/to/dag.json

# Execute a team DAG directly from the command line:
cargo run --bin bao-team -- run /path/to/dag.json
```

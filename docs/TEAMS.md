# Multi-Agent Team Orchestration (bao-team)

BaoClaw provides a hybrid multi-agent team orchestration system designed for high-concurrency,
directed acyclic graph (DAG) workflows, and interactive human-in-the-loop oversight.
Teams can execute complex, multi-stage engineering tasks across parallel waves, sequential steps,
or dependency graphs.

---

## 1. Overview

A BaoClaw team coordinates multiple specialized sub-agents toward a shared objective.
Execution operates in one of three modes:

- **Parallel**: Executes independent sub-agents concurrently.
- **Sequence**: Chains sub-agents in a strict linear pipeline where each agent consumes output from the previous one.
- **DAG**: Schedules sub-agents according to dependency graphs, executing agents in topological waves with parallel branch execution.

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

Teams run under the resident BaoClaw daemon (`baoclaw-core`) and stream live lifecycle events
to connected clients (CLI, TUI, Gateways, and the `bao-team` Cockpit).

```mermaid
flowchart LR
    Client["bao-team CLI / Cockpit\nOR Chat Gateways"]
    Socket["Unix Domain Socket\n(JSON-RPC 2.0 NDJSON)"]
    Daemon["BaoClaw Daemon\n(TeamExecutor)"]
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

## 3. The `bao-team` Developer Workbench & Cockpit

`bao-team` operates in two modes:

1. **Developer Workbench (Offline)**: Validates DAG definitions, matches natural-language intents, and renders DOT graphs without requiring the daemon.
2. **Live Cockpit**: Connects to the running BaoClaw daemon over IPC, streams live progress, and provides interactive checkpoint review.

### 3.1 Command Reference

| Command                                    | Mode          | Description                                                                                     |
| ------------------------------------------ | ------------- | ----------------------------------------------------------------------------------------------- |
| `bao-team match "<query>"`                 | Offline       | Matches natural language queries to pre-registered DAG templates                                |
| `bao-team repl`                            | Offline       | Launches an interactive natural language intent matching REPL                                   |
| `bao-team validate <dag.json>`             | Offline       | Verifies DAG cycles, prints topological order, waves, and critical path                         |
| `bao-team dot <dag.json>`                  | Offline       | Exports the DAG in Graphviz DOT format                                                          |
| `bao-team run <dag.json\|prompt> [--step]` | Live / Hybrid | Spawns and executes a team on the daemon; falls back to offline validation if daemon is offline |
| `bao-team attach <team-id>`                | Live          | Attaches the live cockpit to an actively running team on the daemon                             |

### 3.2 Offline DAG Validation Example

```bash
bao-team validate tests/fixtures/software_audit_dag.json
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
bao-team dot tests/fixtures/software_audit_dag.json | dot -Tpng -o workflow.png
```

### 3.4 Live Cockpit & Interactive Checkpoints

Run a DAG workflow with step-by-step verification:

```bash
bao-team run tests/fixtures/software_audit_dag.json --step
```

During execution, the live cockpit displays wave progress and per-agent indicators:

```text
╔══════════════════════════════════════════════════════════════╗
║  🚀 BaoClaw Team Cockpit: team-7f1c8b3e (dag)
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

### 4.4 `/team abort <team-id>`

Stops execution of an active team.

```text
/team abort team-7f1c8b3e
```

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
      "tools": ["Bash", "Read"],
      "dependencies": []
    },
    {
      "id": "test-runner",
      "role": "Hermetic Test Verifier",
      "prompt": "Run the test suite and check for flaky tests.",
      "tools": ["Bash"],
      "dependencies": []
    },
    {
      "id": "summarizer",
      "role": "Lead Reviewer",
      "prompt": "Synthesize results from linter and test-runner into a PR review.",
      "tools": ["Read"],
      "dependencies": ["linter", "test-runner"]
    }
  ]
}
```

---

## See also

- [Features & command reference](FEATURES.md)
- [Configuration reference](CONFIGURATION.md)
- [Engine internals](INTERNALS.md)
- [Usage guide](USAGE.md)

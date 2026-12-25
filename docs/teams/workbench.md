# kervan-team Workbench & Cockpit

[Home](../../README.md) > [teams](./README.md) > **kervan-team Workbench & Cockpit**

## Contents

- [3. The `kervan-team` Developer Workbench & Cockpit](#3-the-kervan-team-developer-workbench--cockpit)
- [3.1 Command Reference](#31-command-reference)
- [3.2 Offline DAG Validation Example](#32-offline-dag-validation-example)
- [3.3 Visualizing DAG with Graphviz](#33-visualizing-dag-with-graphviz)
- [3.4 Live Cockpit & Interactive Checkpoints](#34-live-cockpit--interactive-checkpoints)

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

Previous: [Team Architecture](architecture.md) | [Index](./README.md) | Next: [Smart Rebuild & Worktree Workspaces](freshness-and-worktrees.md)

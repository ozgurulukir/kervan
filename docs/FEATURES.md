# Kervan Features & Reference

> Feature detail and command reference, extracted from the root README.
> Overview: [README.md](../README.md)

## Features

### 🧠 Persistent Memory

- **Project-level memory** — each project directory gets its own `memory.jsonl`
- **Global memory** — cross-project facts, preferences, and decisions in `~/.kervan/`
- **Long-term recall** — memories are injected into the system prompt automatically
- **Manual control** — `/memory add`, `/memory list`, `/memory delete`

### 📱 Multi-Client, Global Daemon

- **One daemon, all projects** — a single daemon process manages sessions for all your project directories
- **Per-project sessions** — each cwd gets its own session with independent history and memory
- **Multi-device access** — continue a task from another device when it can reach the daemon through a configured gateway
- **Real-time streaming** — all clients see tool calls and responses as they happen
- **No conflicts** — two CLI terminals in different directories use different sessions, no interference
- **Session persistence** — conversations survive daemon restarts, auto-resumed per project

### 🔄 Self-Evolution Engine (Experimental)

A closed learning loop:

- **Trajectory recording** — each query logs its prompt, tool actions, outcome (completed/max-turns/aborted), and duration
- **Skill auto-generation** — complex successful tasks are extracted as reusable skill candidates
- **Self-evaluation nudge** — every 15 tasks, the agent reflects on patterns and creates/improves skills
- **User ratings** — `/rate good|bad|neutral` in the CLI and Telegram records a rating on the last trajectory for preference data (trajectories are written per query with tool actions and outcome)
- **Training-data export** — export trajectories as JSONL in a format that can be adapted for DPO/RLHF fine-tuning
- **Personal evolution** — skills and trajectories are cross-project (`~/.kervan/evolution/`)
- **Evolve tool** — agent can propose, improve, and promote skills; review generated skills before relying on them

### ⏰ Cron Scheduler

- **Periodic tasks** — schedule prompts to run automatically inside the daemon
- **Flexible schedules** — `every 30m`, `every 2h`, `daily 09:00`, `weekly mon 09:00`
- **Result broadcast** — cron results pushed to all connected clients (CLI + Telegram)
- **Persistent** — jobs saved in `~/.kervan/cron.json`, survive daemon restarts
- **Agent tool access** — each job runs with the tools permitted by the daemon configuration
- **Autonomous `CronTool`** — agents can schedule recurring checks and reminders via `CronTool(operation: "add", schedule: "every 2h", prompt: "...")`, inspect with `operation: "list"`, or remove/toggle by job ID
- **Autonomous `TaskTool`** — agents can launch long-running builds, tests, or benchmarks in the background via `TaskTool(operation: "start", description: "...", prompt: "...")`, inspect progress with `operation: "status"`, list tasks with `operation: "list"`, and cancel jobs with `operation: "stop"`

### ⚡ Event-Driven Wake-Ups

- **Wake subscriptions** — daemon events spawn fresh agent sessions: `team.completed`, `task.completed`, `artifact.created`, `artifact.updated`, `cron.job_finished`, and inbound webhooks
- **Event patterns** — exact kinds (`team.completed`), prefix wildcards (`task.*`), or `*`, comma-separated
- **Payload-aware prompts** — the woken session receives the subscription prompt plus the event payload as context; results broadcast to all clients
- **Completion hooks** — `TaskTool` starts and `TeamTool` dispatches accept `on_completion: "<subscription name or follow-up prompt>"` and react to the result the moment it lands — no poll-status loop
- **Webhook trigger** — authenticated `POST /wake/<name>` endpoint (opt-in `wake.webhook_bind`, token from `KERVAN_WAKE_WEBHOOK_TOKEN` env only)
- **Guardrails** — per-subscription rate limit and dedup window, quiet hours, daemon-wide concurrent-wake cap, per-wake turn/cost budget, capped wake history (`/wake history`)
- **Persistent** — subscriptions saved in `~/.kervan/wake.json`, survive daemon restarts
- **Autonomous `WakeTool`** — agents register subscriptions via `WakeTool(operation: "add", name: "...", event_pattern: "team.completed", prompt: "...")` and inspect recent wakes with `operation: "history"`
- **Details** — see [Event-Driven Wake-Ups](EVENT-WAKEUPS.md)

### 📄 Document Q&A

- **Upload files** — PDF, DOCX, and images via Telegram or CLI (`@file.pdf`)
- **Route A** — client-side text extraction (mammoth for DOCX, pdf-parse for PDF)
- **Route B** — native API document blocks (PDF sent directly to Claude/OpenAI)
- **Daemon-side DOCX** — gateway attachment parsing runs a hardened internal extractor (single fixed part, 32 MiB decompression cap, fail-closed on malformed archives); see [INTERNALS](INTERNALS.md)
- **Image understanding** — photos analyzed via multimodal API (both Anthropic and OpenAI compatible)
- **Tab completion** — `@` triggers file path completion in CLI

### 🗂️ Project-Scoped Everything & Fleet Manager

- **`/projects` & `/project` command** — Workspace Fleet Manager: list registered projects with active background team badges (`🟢 Idle`, `⏳ Active Team`), switch (`focus <id|index>`), inspect (`status <id|index>`), and register (`new <path> [desc]`)
- **Central Home Base Dispatch** — dispatch autonomous teams directly into any registered project repository via `TeamTool(project="...")` from Home HQ without leaving context
- **Team tool permissions** — `teams.tool_permissions` (`read_only` default, `inherit`, `bypass`) controls whether team sub-agents may run mutating tools under the operator's allow rules; uncovered calls always fail closed (no prompt channel headless)
- **Worktree-scoped team grants** — `teams.auto_grant_worktree_root` (default `false`, #1332) gives each sub-agent's own worktree root a per-agent runtime permission scope so the built-in file tools work there without a prompt or shell fallback; paths outside it stay denied
- **Workspace trust gate** — explicit per-workspace trust before any agent loop runs: registry keyed by SHA-256 of the canonical git-toplevel, `full`/`read-only` scopes (a read-only workspace denies mutating tools, teams included), headless fail-closed, interactive trust card with Exit as the safe default; `enabled=false` ships as shadow mode (audit-only `workspace.untrusted` feed records). Manage with `/trust` / `kervan trust add|list|revoke` — see [SECURITY.md](../SECURITY.md) "Workspace Trust Model"
- **Multi-Project Concurrency & Isolation** — concurrent teams run with independent working directories, git boundaries, and project-local memories (`.kervan/memory.jsonl`)
- **Auto-scaffold** — `.kervan/` directory with config files created automatically
- **Session per project** — each directory maps to its own persistent session file
- **Auto-resume** — reconnecting to a project automatically restores conversation history
- **Project instructions** — `KERVAN.md` loaded into system prompt per project
- **Memory isolation** — each project has its own memory store

### 🛠️ Built-in Tools

| Tool                            | Description                                                                     |
| ------------------------------- | ------------------------------------------------------------------------------- |
| Shell                           | Shell commands (respects project cwd; aliases Bash/sh/pwsh)                     |
| FileRead / FileWrite / FileEdit | File operations with path validation                                            |
| Grep / Glob                     | Code search and file discovery                                                  |
| WebSearch                       | Brave Search API with retry on rate limits                                      |
| WebFetch                        | Fetch and parse web pages                                                       |
| Memory / MemorySearch           | Long-term memory save and keyword recall                                        |
| Team (`Agent` alias)            | Multi-agent team orchestration and sub-agent dispatch                           |
| Evolve                          | Self-improvement: create/improve skills, export training data                   |
| Todo                            | Task list management                                                            |
| Notebook                        | Jupyter notebook editing                                                        |
| ToolSearch                      | Search across all registered tools                                              |
| ProjectTool                     | Multi-workspace discovery and project registry management                       |
| CatalogTool                     | Query and register the central asset catalog (deliverables, history, decisions) |
| UnifiedSearchTool               | Omni-search across memory, catalog, and the fleet mesh                          |
| Skill                           | Load an available skill into context on demand                                  |
| mailbox                         | Fleet agent mailbox: cross-node messages over the mesh                          |
| ImageGenerator / ImageEditor    | Image generation and editing (OpenAI-compatible image APIs)                     |
| CronTool                        | Autonomous periodic job scheduling and reminder management                      |
| TaskTool                        | Autonomous asynchronous background task management                              |
| WakeTool                        | Event-driven wake subscriptions (spawn sessions on daemon events)               |

### 🔌 Extensible

- **MCP client (stdio / HTTP / SSE)** — the daemon connects configured MCP servers at boot (stdio processes and Streamable HTTP / legacy SSE endpoints) and registers their tools as first-class tools named `mcp__<server>__<tool>`; calls execute against the server with auto-reconnect and live catalog refresh (`/mcp refresh`); `kervan config reload` reconciles the server set itself — added servers start, edited ones rebuild, removed/disabled ones stop and their tools disappear, and an `mcp_enabled` flip applies — without a daemon restart (#1333); tools register as deferred stubs (`mcp_deferred_tools`) that expand to full schemas on first use; `/mcp` shows live per-server state in the CLI and every chat gateway (`/mcp refresh [server]` in the CLI and Telegram), plus an MCP panel in the web UI
- **Skills** — markdown-based skill files loaded into system prompt (personal + project scope)
- **Plugins** — directory-based plugin system with tools, skills, and MCP configs
- **Many LLM models** — Anthropic native + compatible OpenAI-style APIs (OpenRouter, Ollama, vLLM, etc.)

### 🔁 Model Fallback

- **Automatic retry** — rate-limited requests retry with exponential backoff
- **Fallback chain** — configure multiple models; if one is rate-limited, fall back to the next
- **Transparent** — CLI shows model switches in real-time

### ⌨️ Keyboard Shortcuts

- **Ctrl+C** during task → abort current task
- **Ctrl+C** when idle → hint to press again or `/quit`
- **Ctrl+C × 2** → disconnect from daemon
- **Tab** → autocomplete commands and file paths

### 🚀 v2.0 — Intelligence Layer

Phase 2–4 additions that make Kervan smarter, safer, and faster.
Each module below carries an inline status note against its tracking
issue; a few slices remain partial by design and say so.

#### 🔍 Cross-Session Search (#5)

- **SQLite + FTS5** full-text search across all past sessions
- Search by keyword, get ranked results with context snippets
- Find that solution you saw 3 weeks ago in seconds

#### 👤 User Profile (#7) — removed

> `~/.kervan/USER.md` was removed as a dead surface (#1092): its prompt
> contribution was empty in practice, its mutators had no production caller,
> and the session stats it accumulated were already recorded (more
> accurately) in `telemetry.db`. A user-level file with a free-text channel
> still exists: `~/.kervan/AGENTS.md` is loaded into the system prompt before
> the project instruction files (plain Markdown, no section whitelist). An
> existing `USER.md` is left on disk untouched, never read or written.

#### 🔄 Skill Self-Improvement Loop (#8)

> **Status: wired (see #36, closed).** The 15-task self-evaluation nudge
> fires automatically, and the full 5-stage cycle runs on demand via the
> Evolve tool's `run_improvement_cycle` operation.

- **5-stage cycle**: Collect → Evaluate → Improve → Validate → Retire
- Scores skills on relevance rate, success rate, user rating, and staleness
- Auto-retires persistently poor skills, suggests improvements for mediocre ones
- Runs periodically to keep your skill set healthy

#### 📐 Adaptive Compact (#9)

> **Status: wired (see #37, closed).** Compaction now feeds the
> AdaptiveCompactTracker and uses its clamped recommendation
> (8–30 messages) instead of a hardcoded keep_recent. The loss-signal
> branch (user re-asking about pre-compact content) is not wired yet —
> only the compression-ratio adaptation is active.

- `AdaptiveCompactTracker` adjusts `keep_recent` heuristically from compression history
- If the user re-asks about pre-compact content → increase `keep_recent` (preserve more)
- If compression ratio is poor and no information loss → decrease `keep_recent` (compact harder)
- Range: 6–30 messages, auto-adjusted per session

#### 🏥 Tool Health Monitoring (#10)

> **Status: wired and enforced daemon-wide.** Every tool result feeds a
> shared tracker (failure stats accumulate across queries); degraded/failing
> tools produce a Tool Health Warnings block in the dynamic reminder, and a
> tool that reaches **Disabled** is hard-blocked at dispatch until it
> recovers.

- Tracks success/failure/timeout rates per tool, shared across queries
- **3 statuses**: Healthy → Degraded (3 consecutive failures) → Disabled (6 failures)
- Disabled tools are blocked at dispatch with a clear error; Degraded tools
  run with a warning in the dynamic reminder (kept out of the cached prompt)
- Auto-recovers after 5 consecutive successes, or lazily after 30 minutes
  in a non-Healthy status
- Only genuine outcomes move the counters: an aborted turn or a disabled-tool
  refusal neither degrades a tool nor postpones its recovery
- **Visible on demand**: the `toolHealth` RPC returns a snapshot (per-tool
  status, counts, last failure reasons, thresholds), surfaced as
  `/health [all]` in Telegram/WhatsApp/Feishu/the web UI and as the
  one-shot `kervan health [all] [--json]` CLI subcommand (exit code 1 when
  any tool is Disabled)

#### 🎯 Intent Prediction (#11)

> **Status: wired for file/skill warmup.** "Hints in the system prompt" is overstated — prediction warms up files/skills and logs; no prompt hints yet.

- Predicts user intent (coding, debugging, testing, refactoring, git, research…) from message keywords
- Heuristic transition matrix records what intent typically follows what (e.g., CodeWriting → Testing)
- High-confidence predictions trigger tool preloading hints in the system prompt

#### 🏖️ Sandbox Execution (#13)

- Three backends: **Bubblewrap** (Linux namespaces) → **Docker** (containers) → None (direct)
- Auto-detects best available backend at startup
- Configurable: read-only/read-write mounts, network isolation, memory/CPU limits, timeouts

#### 🛡️ Prompt Injection Detection (#14)

> **Status: wired (see #33, closed).** WebFetch runs every fetched page
> through the detector; pages scoring ≥ 0.6 carry an explicit untrusted-
> content banner into the model context and the result reports the score
> and matched patterns. Flagging, not blocking. Local file uploads are
> treated as trusted user input.

- **20 patterns** across 6 categories: instruction override, role hijack, data exfiltration, encoding tricks, hidden payloads, jailbreak
- Heuristic scoring with diminishing returns + multi-category boost
- Four severity levels: Clean → Suspicious → Dangerous → Critical
- `sanitize()` method redacts detected patterns with `[REDACTED]` placeholders

### 🚀 v2.1 — Evolution Engine (NEW)

#### 📋 Workflow Template Engine (#17)

- **5 built-in templates**: `code_review`, `bug_fix`, `feature`, `docs`, `refactor`
- Trigger-based matching (`/review` → code_review template)
- Variable substitution with `${variable}` syntax and step output references `${stepN.output}`
- Conditional workflow steps with `condition` field
- Import/export templates as JSON for sharing
- Create custom templates with custom workflows and variables

#### 🌿 Git Integration (#18)

- **Branch Management**: create, list, switch, merge with name validation and protected branch detection
- **Commit Management**: stage files, commit with conventional format (`feat:`, `fix:`, `chore:`), amend, undo
- **Conflict Resolution**: detect conflicts from merge markers, resolve by taking ours/theirs
- **PR Management**: create pull requests, list by status, review, merge
- SSH and HTTPS credential management with host-based lookup

#### 🧭 Model Router (#19)

> **Status: advisory by design.** The `modelRoute` / `modelBudget` RPCs
> and `/model route` commands work as manual consultation endpoints;
> query-time routing is intentionally not applied (see #40, closed as
> designed). The routing decision reads operator rules from
> `~/.kervan/model_routing.json` (`rules` plus an optional `default`
> fallback model, #639), and `modelBudget` reports the daemon's
> realized spend: every completed turn records its cost into
> `~/.kervan/budget.json`. `modelStats` was removed as dead surface
> (#639); routing rules live in the config file, not an RPC.

- **Intelligent routing**: select model by task type (code/completion/creative/analysis)
- **Cost-aware**: prefer cheaper models for simple tasks, route to premium models for complex work
- **Budget tracking**: set spending limits, track token usage, alert on threshold exceeded
- **Usage learning**: record route history, generate optimization suggestions based on usage patterns
- **Fallback chain**: automatic failover when primary model unavailable

#### 📊 Telemetry & Monitoring (#20)

> **Status: wired (see #41, closed).** Each turn (tool turns and the
> final text turn) is recorded with per-turn token/cost/duration/tool
> data, and session close writes the session summary — the
> `/telemetry` command and stats/trends/export RPCs now return real
> data. `files_changed` is recorded as 0 (not wired).

- **Event collection**: record tool calls, model invocations, errors, session events
- **Trend analysis**: detect increasing/decreasing/stable patterns over time windows
- **Multi-format export**: JSON for programmatic use, CSV for spreadsheet analysis
- **Aggregated statistics**: per-tool usage counts, model distribution, error rates

#### 🔐 Permission Gate (#21)

- **Tool-level access control**: grant/revoke permissions per tool per session
- **Interactive prompts**: ask user for approval before executing sensitive operations
- **Permission caching**: cache decisions with configurable TTL to avoid prompt fatigue
- **Default-deny mode**: start with all tools denied, explicitly grant as needed

### 🖥️ CLI

- **Modular command registry** — CLI commands live in `ts-ipc/cli/commands/` (system, tools, git, model, project, session, team, mesh, find); see the Command Reference below
- **Unix socket IPC**: JSON-RPC 2.0 over Unix domain sockets with NDJSON streaming
- Auto-discovers the fixed daemon socket first (`$XDG_RUNTIME_DIR/kervan.sock` on Linux, `/tmp/kervan-sockets/kervan.sock` on macOS), then falls back to the cwd-hash socket

## Command Reference

### CLI Commands

| Command                   | Description                                                       |
| ------------------------- | ----------------------------------------------------------------- |
| `/projects`, `/project`   | Fleet management: list, focus, status, new, desc                  |
| `/home`                   | Switch to the Home HQ orchestrator session                        |
| `/back`                   | Switch back to the previous project session                       |
| `/tools`                  | List registered tools                                             |
| `/mcp [refresh [server]]` | List MCP servers · refresh/reconnect one or all                   |
| `/skills`                 | List loaded skills                                                |
| `/plugins`                | List installed plugins                                            |
| `/model [name]`           | Show or switch model                                              |
| `/think`                  | Toggle extended thinking mode                                     |
| `/compact`                | Compress conversation context                                     |
| `/memory`                 | Long-term memory: list, add, delete, clear                        |
| `/cron`                   | Scheduled tasks: add, list, remove, toggle                        |
| `/wake`                   | Event wake-ups: add, list, history, remove, toggle                |
| `/diff`                   | Git diff summary                                                  |
| `/commit <msg>`           | Stage all and commit                                              |
| `/git`                    | Git status (branch, changes)                                      |
| `/task`                   | Background tasks: run, list, status, stop                         |
| `/tasks`                  | Full alias of `/task`                                             |
| `/task_stop <id>`         | Stop a background task by ID                                      |
| `/team`, `/teams`         | Multi-agent team orchestration: list, run, status, results, abort |
| `/spec`                   | Spec workflow: list, new, edit, show, status, run                 |
| `/search`                 | Search conversation history: /search <query>                      |
| `/find`                   | Omni-discovery across memory, decisions, and deliverables         |
| `/mesh`                   | Fleet mesh: status, peers, scan, pair, trust tiers                |
| `/trust`                  | Workspace trust registry: list, add, revoke                       |
| `/catalog`                | Catalog: list, status, inspect, search, history, why, decisions   |
| `/session`, `/sessions`   | Session info and active-session list                              |
| `/config [reload\|show]`  | View or reload configuration                                      |
| `/export [p]`             | Export transcript to Markdown                                     |
| `/status`                 | Daemon connection & session overview                              |
| `/voice`                  | Voice input (requires whisper.cpp)                                |
| `/telegram`               | Manage Telegram gateway: start, stop, status                      |
| `/telemetry`              | Telemetry: status, on/off, stats, trends                          |
| `@file.pdf`               | Attach file for Q&A (PDF, DOCX, images)                           |
| `/abort`                  | Cancel current request (or press Ctrl+C)                          |
| `/clear`                  | Clear screen                                                      |
| `/help`                   | Show all commands                                                 |
| `/quit`                   | Disconnect (daemon keeps running)                                 |
| `/shutdown`               | Stop the daemon process                                           |

### Telegram Commands

The following CLI commands are also available in Telegram:

| Command                       | Description                                             |
| ----------------------------- | ------------------------------------------------------- |
| `/tools` `/skills` `/plugins` | List resources                                          |
| `/mcp [refresh [server]]`     | MCP servers with live state · refresh                   |
| `/health [all]`               | Tool health status                                      |
| `/model [name]`               | Show or switch model                                    |
| `/think`                      | Extended thinking tips (informational)                  |
| `/compact`                    | Compress context                                        |
| `/memory`                     | Manage memories                                         |
| `/cron`                       | Manage scheduled tasks                                  |
| `/projects` `/project`        | Fleet management: list, focus, status, new, desc        |
| `/task`                       | Manage background tasks                                 |
| `/tasks`                      | List background tasks                                   |
| `/task_stop <id>`             | Stop a background task by ID                            |
| `/wake`                       | Event wake-ups: list, history, remove, toggle           |
| `/home` `/back`               | Switch between Home HQ and the previous project session |
| `/team`                       | Team orchestration: list, run, status, results, abort   |
| `/find <query>`               | Omni-discovery across memory, decisions, deliverables   |
| `/mesh`                       | Fleet mesh: status, peers, scan, pair, trust tiers      |
| `/catalog`                    | Catalog: list, status, inspect, search, history, why    |
| `/session` `/sessions`        | Session info and active-session list                    |
| `/config`                     | View or reload configuration: `/config [reload\|show]`  |
| `/trust`                      | Workspace trust registry: list, add, revoke             |
| `/diff` `/commit` `/git`      | Git operations                                          |
| `/history [n]`                | Recent conversation                                     |
| `/search <query>`             | Search conversation history                             |
| `/export`                     | Export conversation as Markdown or PDF                  |
| `/spec`                       | Spec workflow: list, new, show, status, run, edit       |
| `/rate`                       | Rate the last reply                                     |
| `/start`                      | Show the welcome message                                |
| `/clear`                      | Clear the conversation history                          |
| `/abort`                      | Cancel current task                                     |
| `/status`                     | Gateway status                                          |
| `/quit` `/shutdown`           | Disconnect gateway / shut down the daemon               |
| `/help`                       | Show all commands                                       |
| 📎 Upload file                | Send PDF/DOCX/image for Q&A                             |

The bot menu is synced from the gateway's own command registry at startup
(`gateways/telegram/src/commands.ts`); messages starting with an unregistered
slash command are passed to the model as plain text. The registry is derived
from the shared `CANONICAL_COMMAND_REGISTRY`, so fleet-dispatch commands such
as `/team`, `/find`, `/mesh`, and `/catalog` work here just like on the CLI.
Durable-state commands (`/trust`, `/config`, `/task`, `/task_stop`, `/cron`,
`/wake`, `/team`, `/mesh`) are refused outside a direct message with the bot.

### Telegram Setup

1. Create a bot via [@BotFather](https://t.me/BotFather)
2. Add token to `~/.kervan/config.json`
3. Start from CLI: `/telegram start`

Upload documents and images directly in Telegram chat — the bot extracts text and sends it to the AI.

### Cron Examples

```
every 30m         "Check server health"
daily 09:00       "Run security scan and report vulnerabilities"
weekly mon 09:00  "Review PRs and summarize top issues"
```

Schedules accept three forms: `every <duration>` (minimum 60 seconds,
e.g. `every 30m`, `every 2h30m`), `daily HH:MM`, and `weekly <day> HH:MM`.
Standard 5-field cron expressions are not supported.

### Self-Evolution Loop

```
                     ┌──────────────────┐
                     │   Daily Usage    │
                     └────────┬─────────┘
                              │
                              ▼
                     ┌──────────────────┐
                     │  Auto Evaluation │
                     └────────┬─────────┘
                              │
               ┌──────────────┴──────────────┐
               ▼                             ▼
       Lower performance             High performance
               │                             │
               ▼                             ▼
    Suggest tool/prompt fix          Save as good example
               │                             │
               ▼                             ▼
          Human review                Training dataset
               │                             │
               ▼                             ▼
          Apply change                 Model fine-tune
```

The self-evolution engine continuously observes session trajectories:

1. **Auto Evaluation**: Each completed task is scored on duration, token efficiency, tool call accuracy, and error rate.
2. **Failure Analysis**: When a task fails or requires >5 tool calls, the engine identifies root causes (tool failure, ambiguous prompt, model limitation).
3. **Targeted Evolution**: Suggests concrete improvements — either creating a new tool via the Evolve tool, refining an existing tool, or updating model instructions.
4. **Dataset Export**: Collects high-quality trajectories and exports them in standard DPO / SFT formats for fine-tuning smaller models.

#### Evolutionary Pipeline

```
Collect trajectories ──→ Filter & score ──→ Identify failure patterns
                                                  │
                                                  ▼
                                       Evolve tool/skill/prompt
                                                  │
                                                  ▼
                                            A/B benchmark
                                                  │
                                                  ▼
          Better performance ──→ Loop continues
                   │
                   ▼
           Export trajectories ──→ DPO/RLHF dataset preparation
                                  for smaller models
```

#### Training Data Export

```bash
# Inside Kervan, ask the agent:
> Export training data for fine-tuning

# Or use the Evolve tool directly:
# The agent calls Evolve(operation: "export_training")
# Output: ~/.kervan/evolution/training_export.jsonl
```

Each trajectory contains: prompt, tool actions, outcome, user rating (good/bad/neutral). Rated trajectories can be used as inputs when preparing preference pairs for DPO training.

## See also

- [Multi-agent teams](TEAMS.md)
- [Usage guide](USAGE.md)
- [Configuration reference](CONFIGURATION.md)
- [Engine internals](INTERNALS.md)

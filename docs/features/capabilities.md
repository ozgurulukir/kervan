# Kervan Features & Reference

[Home](../../README.md) > [features](./README.md) > **Kervan Features & Reference**

## Contents

- [Features](#features)

> Feature detail and command reference, extracted from the root README.
> Overview: [README.md](../../README.md)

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
- **Details** — see [Event-Driven Wake-Ups](../operations/README.md)

### 📄 Document Q&A

- **Upload files** — PDF, DOCX, images, and text files (`.md`, `.txt`, `.json`, `.csv`, logs, source code) via web chat, desktop picker, or CLI (`@file.pdf`, `@notes.md`)
- **Route A** — client-side text extraction (mammoth for DOCX, pdf-parse for PDF)
- **Route B** — native API document blocks (PDF sent directly to Claude/OpenAI; OpenAI-compatible providers inline DOCX and text documents as capped, provenance-framed text)
- **Daemon-side DOCX** — gateway attachment parsing runs a hardened internal extractor (single fixed part, 32 MiB decompression cap, fail-closed on malformed archives); see [INTERNALS](../internals/README.md)
- **Image understanding** — photos analyzed via multimodal API (both Anthropic and OpenAI compatible)
- **Tab completion** — `@` triggers file path completion in CLI

### 🗂️ Project-Scoped Everything & Fleet Manager

- **`/projects` & `/project` command** — Workspace Fleet Manager: list registered projects with active background team badges (`🟢 Idle`, `⏳ Active Team`), switch (`focus <id|index>`), inspect (`status <id|index>`), and register (`new <path> [desc]`)
- **Central Home Base Dispatch** — dispatch autonomous teams directly into any registered project repository via `TeamTool(project="...")` from Home HQ without leaving context
- **Team tool permissions** — `teams.tool_permissions` (`read_only` default, `inherit`, `bypass`) controls whether team sub-agents may run mutating tools under the operator's allow rules; uncovered calls always fail closed (no prompt channel headless)
- **Worktree-scoped team grants** — `teams.auto_grant_worktree_root` (default `false`, #1332) gives each sub-agent's own worktree root a per-agent runtime permission scope so the built-in file tools work there without a prompt or shell fallback; paths outside it stay denied
- **Workspace trust gate** — explicit per-workspace trust before any agent loop runs: registry keyed by SHA-256 of the canonical git-toplevel, `full`/`read-only` scopes (a read-only workspace denies mutating tools, teams included), headless fail-closed, interactive trust card with Exit as the safe default; `enabled=false` ships as shadow mode (audit-only `workspace.untrusted` feed records). Manage with `/trust` / `kervan trust add|list|revoke` — see [SECURITY.md](../../SECURITY.md) "Workspace Trust Model"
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

- **MCP client (stdio / HTTP / SSE)** — the daemon connects configured MCP servers at boot (stdio processes and Streamable HTTP / legacy SSE endpoints) and registers their tools as first-class tools named `mcp__<server>__<tool>`; calls execute against the server with auto-reconnect and live catalog refresh (`/mcp refresh`); `kervan config reload` and `config.set` on `mcp_*` keys reconcile the server set themselves — added servers start, edited ones rebuild, removed/disabled ones stop and their tools disappear, and an `mcp_enabled` flip applies — without a daemon restart (#1333, #1375); tools register as deferred stubs (`mcp_deferred_tools`) that expand to full schemas on first use; `/mcp` shows live per-server state in the CLI and every chat gateway (`/mcp refresh [server]` in the CLI and Telegram), plus an MCP panel in the web UI
- **Skills** — markdown-based skill files loaded into system prompt (personal + project scope)
- **Plugins** — directory-based plugin system with tools, skills, and MCP configs
- **Many LLM models** — Anthropic native + compatible OpenAI-style APIs (OpenRouter, Ollama, vLLM, etc.)

### 🔁 Model Fallback

- **Automatic retry** — rate-limited requests retry with exponential backoff
- **Fallback chain** — configure multiple models; if one is rate-limited, fall back to the next
- **Transparent** — CLI shows model switches in real-time

### ⌨️ Keyboard Shortcuts

- **Ctrl+C** during task → abort current task (inputs queued behind it are discarded)
- **Ctrl+C** when idle → hint to press again or `/quit`
- **Ctrl+C × 2** → disconnect from daemon
- **Tab** → autocomplete commands and file paths

Previous: [Desktop Shell (Experimental)](../usage/desktop-shell.md) | [Index](./README.md) | Next: [Intelligence & Evolution Layer](intelligence-layer.md)

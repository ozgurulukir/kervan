# Command Reference

[Home](../../README.md) > [features](./README.md) > **Command Reference**

## Contents

- [Command Reference](#command-reference)
- [CLI Commands](#cli-commands)
- [Telegram Commands](#telegram-commands)
- [Telegram Setup](#telegram-setup)
- [Cron Examples](#cron-examples)
- [Self-Evolution Loop](#self-evolution-loop)
- [Evolutionary Pipeline](#evolutionary-pipeline)
- [Training Data Export](#training-data-export)
- [See also](#see-also)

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

- [Multi-agent teams](../teams/README.md)
- [Usage guide](../usage/README.md)
- [Configuration reference](../configuration/README.md)
- [Engine internals](../internals/README.md)

Previous: [Intelligence & Evolution Layer](intelligence-layer.md) | [Index](./README.md) | Next: [Configuration Reference](../configuration/layout-and-policies.md)

# Gateway Slash Commands (/team)

[Home](../../README.md) > [teams](./README.md) > **Gateway Slash Commands (/team)**

## Contents

- [4. Gateway Slash Commands (`/team`)](#4-gateway-slash-commands-team)
- [4.1 `/team list`](#41-team-list)
- [4.2 `/team run <task | [mode] [count] [task]>`](#42-team-run-task--mode-count-task)
- [4.3 `/team status <team-id>`](#43-team-status-team-id)
- [4.4 `/team results <team-id>`](#44-team-results-team-id)
- [4.5 `/team abort <team-id>`](#45-team-abort-team-id)
- [4.6 `/team pause <team-id>` and `/team resume <team-id>`](#46-team-pause-team-id-and-team-resume-team-id)
- [4.7 `/catalog`](#47-catalog)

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

Previous: [Smart Rebuild & Worktree Workspaces](freshness-and-worktrees.md) | [Index](./README.md) | Next: [DAG Workflow Template Schema](dag-schema.md)

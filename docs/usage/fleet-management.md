# Workspace Fleet Management

[Home](../../README.md) > [usage](./README.md) > **Workspace Fleet Management**

## Contents

- [8. Workspace Fleet Management & Polyrepo Dispatch](#8-workspace-fleet-management--polyrepo-dispatch)
- [Fleet Oversight with `/project`](#fleet-oversight-with-project)
- [Inspecting a Project & Background Teams](#inspecting-a-project--background-teams)
- [Creating a Project (and the trust step)](#creating-a-project-and-the-trust-step)
- [Pruning Unopenable Projects](#pruning-unopenable-projects)
- [Removing a Project (state only)](#removing-a-project-state-only)
- [Dispatching Teams into Remote Repositories](#dispatching-teams-into-remote-repositories)
- [Home Base HQ & Dual-Persona Assistant](#home-base-hq--dual-persona-assistant)

## 8. Workspace Fleet Management & Polyrepo Dispatch

When operating in multi-repository codebases or central orchestrator workflows, Kervan provides first-class fleet tracking and natural language dispatch across projects.

### Fleet Oversight with `/project`

Manage your fleet of registered repositories and view active background teams:

```text
/project list
```

Output:

```text
📂 Registered Projects & Fleet (2)

  1.  backend — 🟢 Idle (12m ago)
      ID:   b1a2c3d4
      Path: /home/user/code/backend
      Desc: API and microservices

  2.  web — ⏳ Active Team (team-8a1c) (just now)
      ID:   e5f6g7h8
      Path: /home/user/code/web
      Desc: Frontend client application

  Focus: /project focus <id|idx>  ·  Status: /project status <id|idx>  ·  New: /project new <path> [desc]
```

### Inspecting a Project & Background Teams

```text
/project status web
```

Renders a deep inspection card including repository paths, session ID, last active timestamp, running teams, token consumption, and completed teams.

### Creating a Project (and the trust step)

```text
/project new /home/user/code/new-service "New service"
```

The daemon refuses an untrusted workspace with zero writes: no registry entry and no `.kervan/`
scaffolding is left behind. Trust the directory first, or let the chat bridge do both in order:

```text
/projects new /home/user/code/new-service "New service" --trust --scope full
```

`--scope full` is required for a workspace that will be edited; the default `--trust` grant is
`read-only`. A `--trust` target must be an absolute path, so the grant and the create resolve the
same workspace; quote a path or description that contains spaces. In the web UI, the **Add
workspace** form in the projects sidebar submits exactly this command sequence, and each row shows
its current trust scope.

### Pruning Unopenable Projects

```text
/project prune
```

Removes every registry entry whose directory the daemon reports as `exists: false`, by id. The
directories are not touched, rows with a running team are reported rather than removed, and the web
sidebar offers the same action behind its "N not openable" summary row.

### Removing a Project (state only)

```text
/project remove web
```

Unregisters the project entry. The directory is **never deleted**: this drops a pointer, which is
useful when a workspace is missing after a reboot or rename. Removal fails closed while the project
has a running team (including symlinked or alternate spellings of its working directory); use
`/project status` to confirm, then stop the team first.

### Dispatching Teams into Remote Repositories

From any session (including Home HQ), prompt the model to dispatch a team into another project:

> "Dispatch a parallel team to audit dependencies in the backend project."

The model invokes `TeamTool(task="Audit dependencies", project="backend", mode="parallel")`. The team executes directly inside `/home/user/code/backend` with isolated working directory, git state, and project-local memory (`backend/.kervan/memory.jsonl`).

### Home Base HQ & Dual-Persona Assistant

When launching `kervan` without targeting a specific repository or connecting through chat gateways (Telegram, WhatsApp, Feishu, Web), you are placed in **Home Base** (`~/.kervan/workspace/`).

Home Base operates with a **Dual-Persona**:

1. **Personal Assistant:** Directly answers general questions, brainstorming, web research, personal reminders (`/cron`), and scratchpad drafting without delegating to sub-agents.
2. **Engineering Director:** Dispatches multi-agent teams or sub-agents into registered repositories via `/project` and `TeamTool`. Direct code modification in Home Base is restricted to keep your home environment clean.

> **Tip:** You can place a custom `~/.kervan/ASSISTANT.md` to define a personal name, tone of voice, or special instructions for your Home Base assistant.

---

Previous: [Directory Layout](directory-layout.md) | [Index](./README.md) | Next: [Troubleshooting](troubleshooting.md)

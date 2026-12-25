# Running the Daemon

[Home](../../README.md) > [usage](./README.md) > **Running the Daemon**

## Contents

- [3. Running the Daemon](#3-running-the-daemon)
- [Option A: Automatic startup (default, works out of the box)](#option-a-automatic-startup-default-works-out-of-the-box)
- [Option B: Register as a system service (recommended for production)](#option-b-register-as-a-system-service-recommended-for-production)
- [Linux (systemd user service)](#linux-systemd-user-service)
- [macOS (launchd)](#macos-launchd)
- [Windows (Service)](#windows-service)
- [Daemon Launch CLI Flags](#daemon-launch-cli-flags)
- [Workspace Trust (`kervan trust`)](#workspace-trust-kervan-trust)
- [How the daemon shuts down gracefully](#how-the-daemon-shuts-down-gracefully)

## 3. Running the Daemon

### Option A: Automatic startup (default, works out of the box)

**No need to start the daemon manually.** When you open any client, if the daemon is not running, one is forked automatically.

Socket paths:

- Linux: `$XDG_RUNTIME_DIR/kervan.sock` (usually `/run/user/<UID>/kervan.sock`)
- macOS: `/tmp/kervan-sockets/kervan.sock`
- Windows: `%TEMP%\kervan-sockets\kervan.sock`

### Option B: Register as a system service (recommended for production)

More robust: starts at boot and restarts automatically on crash.

#### Linux (systemd user service)

```bash
mkdir -p ~/.config/systemd/user/
cp deploy/systemd/kervan.service ~/.config/systemd/user/
# Edit the service file if you need to change the ExecStart path
systemctl --user daemon-reload
systemctl --user enable --now kervan        # start at boot + start now

# Management commands
systemctl --user status kervan
systemctl --user restart kervan
systemctl --user stop kervan
journalctl --user -u kervan -f              # daemon + unit logs when systemd-managed
```

Under systemd (`JOURNAL_STREAM` / `INVOCATION_ID` set), `kervan-core --daemon`
keeps `stderr` attached to journald (`log_sink: "journal"`), so `journalctl`
provides rotation and persistence across reboots. Only detached launches (outside
systemd) redirect `stderr` to `<state root>/logs/daemon.log` (`8 MiB` cap, `.1`..`.3`
rotation) — never tmpfs.

#### macOS (launchd)

```bash
cp deploy/launchd/com.kervan.daemon.plist ~/Library/LaunchAgents/
sed -i '' "s/YOUR_USERNAME/$(whoami)/g" ~/Library/LaunchAgents/com.kervan.daemon.plist
launchctl load ~/Library/LaunchAgents/com.kervan.daemon.plist
launchctl start com.kervan.daemon

# Management
launchctl list | grep kervan
launchctl stop com.kervan.daemon
launchctl unload ~/Library/LaunchAgents/com.kervan.daemon.plist  # uninstall
```

#### Windows (Service)

```powershell
cd deploy\windows
# Elevated: a real Windows service (the default flag-less run on an
# interactive desktop installs a per-user Scheduled Task instead).
PowerShell -ExecutionPolicy Bypass -File install.ps1 -Mode MachineService

# Management (MachineService)
Get-Service KervanDaemon
Start-Service KervanDaemon
Stop-Service KervanDaemon
Restart-Service KervanDaemon
# Management (per-user ScheduledTask install)
Get-ScheduledTask KervanDaemon
Start-ScheduledTask KervanDaemon
Stop-ScheduledTask KervanDaemon

# Uninstall
PowerShell -ExecutionPolicy Bypass -File uninstall.ps1
```

### Daemon Launch CLI Flags

The resident daemon binary (`kervan-core`) supports launching with explicit configuration and runtime overrides:

```bash
kervan-core [flags]
```

| Flag        | Argument                                | Description                                                                                                                                                                                                                |
| ----------- | --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--config`  | `<path>`                                | Custom configuration file path (bypasses default `~/.kervan/config.json`)                                                                                                                                                  |
| `--model`   | `<name>`                                | Override primary model name at launch (highest precedence, overrides project config and env vars)                                                                                                                          |
| `--profile` | `<name>`                                | Select active model profile at launch (must exist in global `model_profiles`)                                                                                                                                              |
| `--cwd`     | `<path>`                                | Working directory for project-local scoping (defaults to current directory)                                                                                                                                                |
| `--daemon`  | —                                       | Run daemonized in the background (`stderr` → journald or `<state root>/logs/daemon.log`)                                                                                                                                   |
| `--sandbox` | `bwrap` \| `docker` \| `none` \| `auto` | Sandboxed command execution backend (`auto` detects the best available backend; bare `--sandbox` is equivalent; mounts the working directory read-write and the state `skills` dir read-only — never the whole state root) |
| `--think`   | `<budget_tokens>`                       | Extended thinking budget in tokens                                                                                                                                                                                         |
| `--resume`  | `<session_id>`                          | Resume an existing session by ID                                                                                                                                                                                           |

Both space syntax (`--model claude-3-opus`) and equals syntax (`--model=claude-3-opus`) are supported. Unknown flags and positional arguments are rejected with a usage error (exit code 1) before the daemon starts; `--help`/`--version` short-circuit and print immediately.

### Workspace Trust (`kervan trust`)

The daemon keeps a registry of trusted workspace directories in the **global** config (`trust_gate` section — repo-local configs can never grant trust to themselves). Each entry binds to the canonical git toplevel of the workspace, keyed by a SHA-256 digest, so nested-directory sessions resolve to the same entry and a moved or renamed workspace never aliases an old grant.

```bash
kervan trust add /path/to/project                 # grant full trust (persisted)
kervan trust add /path/to/project --scope read-only
kervan trust list                                 # show the registry
kervan trust revoke /path/to/project              # revoke by path or SHA-256
```

Behavior depends on `trust_gate.enabled` (`true` on fresh installs, `false` preserved on existing configs that omitted it):

- **Enabled (fresh-install default)**: the daemon refuses untrusted workspaces at startup and when a client connects with an untrusted cwd (fail-closed, with remediation). An interactive foreground launch shows a trust card whose default is _Exit_; headless runs refuse with remediation instead of auto-trusting.
- **Shadow mode (`false`)**: the gate never blocks — an untrusted workspace only leaves a `workspace.untrusted` audit record on the fleet event feed. Behavior is otherwise unchanged.
- **`KERVAN_TRUST_WORKSPACE=1`**: one-shot full trust for that daemon invocation only — never persisted, never applied to client-supplied cwds.

A running daemon picks up registry changes made by `kervan trust` on `kervan config reload` — no restart needed (the IPC `trust.add`/`trust.list`/`trust.revoke` calls — used by the web trust card — refresh the daemon's live view without a reload; only CLI edits need the reload).

`kervan trust add|list|revoke`, `kervan config reload`, `kervan doctor` and `kervan --version` are **workspace-independent**: they open no session, so they still work when the current directory is untrusted or has moved (the case where every workspace-scoped command fails closed). That is the recovery path for a moved workspace:

```bash
cd /new/path/to/project
kervan trust add /new/path/to/project   # persists the new canonical path
kervan config reload                    # running daemon sees it; no restart
kervan skills status                    # now permitted (was refused above)
```

`KERVAN_TRUST_WORKSPACE=1` is a **daemon-startup one-shot only** — it does not affect CLI invocations. See [INTERNALS.md](../internals/README.md) §14 for the registry semantics and gate points.

### How the daemon shuts down gracefully

When the daemon receives a shutdown signal (SIGTERM/SIGINT or Windows SCM Stop):

1. It triggers `persist_all()` — writing all active sessions to `~/.kervan/sessions/`
2. It exits safely

**Sessions are not lost**: after the daemon restarts, sessions are automatically restored from disk (message history + memory summaries).

---

Previous: [Configuring Models](models.md) | [Index](./README.md) | Next: [Starting Each Frontend](frontends.md)

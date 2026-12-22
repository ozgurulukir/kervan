# Kervan Usage Guide

Kervan is an AI coding assistant built on a daemon architecture. A single resident daemon process serves all frontends (CLI / Web / Telegram / Feishu / WhatsApp), sharing configuration, the session pool, and memory.

---

## 1. Installation

### Linux / macOS

```bash
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
./install.sh
```

- Install directory: `~/.kervan/`
- Launcher directory: `~/.local/bin/` (make sure it is in your `$PATH`)
- Automatically builds the Rust core + installs all TS gateway dependencies
- Automatically generates 5 launchers: `kervan`, `kervan-web`, `kervan-telegram`, `kervan-feishu`, `kervan-whatsapp`

### Windows (native)

Native Windows runs the daemon as the `KervanDaemon` service over named-pipe
IPC; the CLI/gateways and the service meet on a pinned rendezvous directory
(`KERVAN_SOCKET_DIR`), so no WSL2 is required. The Rust CLI (`kervan mesh …`,
`kervan-team`) now attempts the named-pipe connect directly — named pipes
cannot be stat'ed, so it no longer short-circuits on the missing socket _file_
— so a running `KervanDaemon` is reachable instead of reporting a false
"daemon not running", and a failed connect names `\\.\pipe\kervan-kervan.sock`
(#892). The meta-scan discovery the TS surfaces (interactive CLI, gateways) use
probes registration liveness with a zero-signal `process.kill(pid, 0)` that
reads `EPERM` — which a non-elevated client gets probing the SYSTEM-owned
daemon — as alive (#915): a well-formed probe answers only `ESRCH` (gone) or
`EPERM` (alive but unsignalable), so every other failure reads as dead. The
service daemon's registration is therefore honored instead of triggering a
doomed second daemon. When a spawned engine exits before printing its socket
line, the CLI fails immediately with the captured stderr instead of hanging on
the spinner for the 60-second startup timer.

Prerequisites (elevated PowerShell only for a `-Mode MachineService` install;
the default per-user ScheduledTask install is non-elevated):

- Rust — the version pinned in [`rust-toolchain.toml`](https://github.com/ozgurulukir/kervan/blob/master/rust-toolchain.toml); rustup installs it on the first `cargo` call ([rustup](https://rustup.rs))
- Node.js 22.19+ and npm (the floor declared in the root `package.json` `engines`)
- git

```powershell
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
PowerShell -ExecutionPolicy Bypass -File .\install.ps1 -InstallService
```

`install.ps1` builds the Rust core, installs workspace deps (`npm ci`), builds
the CLI bundle (`ts-ipc\dist\kervan.mjs`), installs bundled skills, creates `.cmd`
launchers (`kervan`, `kervan-web`, etc.) in
`%USERPROFILE%\.kervan\bin\` on your User `PATH`, and delegates service
registration to `deploy\windows\install.ps1` when `-InstallService` is passed
(with `-Mode Auto|ScheduledTask|MachineService`,
`-RunAs LocalSystem|CurrentUser`, `-NonInteractive`, `-SkipBuild`,
`-ForceDeps`, `-NoPath`; interactive desktops default to per-user
`ScheduledTask` so tool shells retain Windows Credential Manager / `gh auth`,
#940, while `MachineService -RunAs LocalSystem` preserves operator-readable
`workspace` ACLs across installs and upgrades, #939). If `KervanDaemon` is already registered as a service, `-Mode Auto` stays in `MachineService` (also through the self-elevated upgrade path); switch to a per-user task only after removing the service with an elevated `deploy\windows\uninstall.ps1`. Deps reinstall automatically when `package-lock.json`
changed since the last install (its hash is stamped into
`node_modules\.kervan-deps-stamp`), so `git pull` plus a re-run is normally
the whole update (the build-output lock caveat below still applies). The
destination is **self-contained** (#930): the TS sources, their dependency
trees and the bundle are deployed into `%USERPROFILE%\.kervan` next to the
binaries, and the launchers run only from there — moving or deleting the
clone leaves every installed command working. The repo is needed to build and
re-install, not to run. Upgrades are the same command — but the image lock bites before
the installer: a running `KervanDaemon` holds the lock on `kervan-core.exe`,
and when the daemon runs from the build output
(`kervan-core\target\release\kervan-core.exe`, the default `DaemonPath` for
a direct `deploy\windows\install.ps1` run — an `-InstallService` install
copies the exe to `%USERPROFILE%\.kervan\bin` instead), the rebuild itself
fails first — `cargo build --release` cannot link the locked exe
(`error: failed to remove file ... (os error 5)`). `Stop-Service
KervanDaemon`, rebuild, then re-run the same `install.ps1 -InstallService`
(its final step starts the service again). The installer's own copy step
stays lock-aware for the extracted-asset upgrade path (where the
service runs from a non-build location): it stops the service to release the
lock when elevated (and restarts it afterwards); non-elevated interactive
runs offer a self-elevation re-run — one `[Y/n]` confirm, one UAC prompt, and
the elevated run stops the service for the copy, restarts it, and round-trips
`health` (warns on timeout, never fails) — while `-NonInteractive` keeps the
manual `Stop-Service KervanDaemon` route rather than spawning UAC.

For service-only registration or upgrades from a prebuilt binary:

```powershell
cd deploy\windows
PowerShell -ExecutionPolicy Bypass -File install.ps1
# Non-interactive upgrade with an explicit daemon path:
PowerShell -ExecutionPolicy Bypass -File install.ps1 -DaemonPath ..\..\kervan-core\target\release\kervan-core.exe -NonInteractive
# Run the service under your user account instead of LocalSystem:
PowerShell -ExecutionPolicy Bypass -File install.ps1 -RunAs CurrentUser
```

Under a `LocalSystem` MachineService (`-Mode MachineService`, the elevated
install — not the default ScheduledTask, which shares your profile) the
service keeps its own state root
(`C:\ProgramData\kervan\home`), so seed it from your profile before the
first use — `-RunAs CurrentUser` shares your config and needs no copy
(note: `CurrentUser` requires your real account password, not a Windows Hello
PIN, and does not work with passwordless Microsoft Accounts — use `LocalSystem`
if you sign in with a PIN or passwordless MSA).

`install.ps1` now hardens `%ProgramData%\kervan` itself — owner
`Administrators`, a protected DACL granting full control to SYSTEM and
Administrators, read-only `Users` access (discovery metadata stays scannable by
user sessions — #831's threat is write access, not read) with inheritance off —
and refuses a reparse-point, a foreign-owned non-hardened root, or a junction
child under an already-trusted root, so the parent root is trusted (#831). A
pre-#831 root (SYSTEM/Administrators owner, inherited DACL) is hardened in
place on upgrade — no data is deleted; only a foreign owner or a reparse point
refuses. The manual `icacls` below still matters only for the copied
`config.json`, whose `Copy-Item` does not carry the source ACL.

```powershell
# as yourself, from the repo root: writes %USERPROFILE%\.kervan\config.json
node ts-ipc\dist\kervan.mjs init

# elevated: seed the service's state root, then reload it (the daemon reads
# config at startup and does not watch the file)
$svcHome = 'C:\ProgramData\kervan\home\.kervan'
New-Item -ItemType Directory -Force $svcHome | Out-Null
Copy-Item "$env:USERPROFILE\.kervan\config.json" "$svcHome\config.json"
# Copy-Item does not carry the source ACL; the parent root is hardened
# automatically, but keep the copied config itself SYSTEM + Administrators only
# (it holds a plaintext api_key/token).
icacls $svcHome /inheritance:r /grant:r 'SYSTEM:(OI)(CI)F' 'Administrators:(OI)(CI)F' | Out-Null
Restart-Service KervanDaemon

# from a NEW terminal (PATH updates reach new shells only; a fresh
# LocalSystem install pins your SID into the pipe DACL, so a normal
# terminal connects - installs without the pin need an elevated
# one, #906)
kervan health
```

The named pipe carries the daemon token's kernel DACL: under the default
`LocalSystem` service only `SYSTEM` and `Administrators` tokens connect, so a
standard-session CLI sees `connect EPERM` (#906). Fresh installs pin the
installing user's SID into the pipe DACL (`KERVAN_PIPE_CLIENT_SID` in the
service environment) so your normal terminal connects while other accounts
stay denied; installs without the pin need an elevated terminal, or a
`-RunAs CurrentUser` service whose pipe follows your own token.

The service copy is a snapshot: after changing providers or rotating a key in
`%USERPROFILE%\.kervan\config.json`, re-run the copy above and
`Restart-Service KervanDaemon`.

Service management:

```powershell
Get-Service KervanDaemon
Start-Service KervanDaemon
Stop-Service KervanDaemon
Restart-Service KervanDaemon
```

Logs: the daemon logs to stderr (or `<state root>/logs/daemon.log` when detached/in Windows Service mode); start/stop errors appear in **Event Viewer →
Windows Logs → Application**.

Re-run `install.ps1` at any time to replace the service with a rebuilt binary
(idempotent; stop the service before rebuilding if the daemon runs from
`target\release` — see the lock note above). The installer is update-aware:
deps reinstall on `package-lock.json` drift, and a non-elevated interactive
run offers one UAC self-elevation when the running service holds the binary
lock. Uninstall (keeps your data; add
`-Purge` to also delete data):

```powershell
PowerShell -ExecutionPolicy Bypass -File uninstall.ps1
```

Full details and troubleshooting: [`deploy/windows/README.md`](../deploy/windows/README.md).

> WSL2 alternative: the Unix daemon also runs inside WSL2 (`./install.sh`) if
> you prefer not to use a Windows service.

---

## 2. Configuring Models (~/.kervan/config.json)

### 2.1 Interactive setup (recommended): `kervan init`

`kervan init` walks you through provider setup in under a minute:

1. **Pick a provider preset** — Anthropic, OpenAI, OpenRouter, Zhipu GLM, DeepSeek, OpenCode Go (subscription gateway, OpenAI-compatible), Ollama (local), or a custom Anthropic-/OpenAI-compatible endpoint. API keys already present in the environment (`ANTHROPIC_API_KEY` / `OPENAI_API_KEY`) are detected and offered for reuse.
2. **Base URL / model / context window** — prefilled from the preset; press Enter to accept.
3. **API key** — entered with echo disabled, or reuse the detected environment key.
4. **Verify before save** — a free authenticated metadata call (`GET /v1/models`, no billable completion) checks the endpoint and key. On failure you can retry, save anyway, or cancel; a failed verification never overwrites the existing primary profile.
5. **Atomic save** — the profile is merged into `~/.kervan/config.json` (written atomically, `0600`), set as primary, and the legacy mirror fields stay in sync.

Non-interactive (scripted) setup uses the same flow with flags:

```bash
# Interactive wizard
kervan init

# Scripted: GLM via the Anthropic-compatible endpoint, verified before save
kervan init --preset glm --profile glm52 --model glm-5.2 \
  --base-url https://open.bigmodel.cn/api/anthropic \
  --api-key "$GLM_API_KEY"

# Abort without saving when verification fails
kervan init --preset openrouter --model anthropic/claude-sonnet-4.5 \
  --api-key "$OPENROUTER_API_KEY" --strict-probe

# Local Ollama needs no key
kervan init --preset ollama --model llama3.1 --no-probe
```

`kervan doctor --probe` re-runs the same verification against the saved primary profile anytime.

### 2.2 Manual configuration

Edit `~/.kervan/config.json` using the `model_profiles` table (primary/fallback models can mix `api_type`):

```json
{
  "model_profiles": {
    "glm52": {
      "model": "glm-5.2",
      "api_type": "anthropic",
      "api_key": "your-key-here",
      "base_url": "https://open.bigmodel.cn/api/anthropic",
      "context_window": 1000000,
      "auto_compact_threshold_ratio": 0.85
    },
    "ds": {
      "model": "deepseek-chat",
      "api_type": "openai",
      "api_key": "your-ds-key",
      "base_url": "https://api.deepseek.com",
      "context_window": 64000
    }
  },
  "primary_profile": "glm52",
  "fallback_profiles": ["ds"]
}
```

**The old format** (`model` + `fallback_models` string array) is still supported and migrated automatically at startup.

API key precedence: `model_profiles.*.api_key` > environment variables (`ANTHROPIC_API_KEY` / `OPENAI_API_KEY`).

### Live Configuration Hot-Reload & Mutation

Configuration can be dynamically reloaded or modified at runtime without restarting the daemon:

- `/config` — View current running configuration (credentials automatically masked).
- `/config reload` — Re-read `~/.kervan/config.json` from disk, syncing defaults for **new** sessions, concurrency limits, and operational knobs without gateway disconnects (already-live sessions keep their own active model until switched with `/model` or `kervan model set`). The CLI form `kervan config reload` sends the same IPC without opening a session, so it also works in an untrusted or moved workspace (see [Workspace Trust](#workspace-trust-kervan-trust)).
- `/config set <key> <value> [--confirm]` — Atomically mutate a configuration key on disk and in memory (e.g. `/config set max_parallel_tools 12`). Privileged keys (`permissions.*`, `network.*`, `wake.webhook_bind`, `teams.tool_permissions`, `bash_env_allowlist`) require `--confirm`. **CLI-only** — gateway chat surfaces (Telegram/WhatsApp/Feishu/Web) expose `/config` `reload`/`show` only, never mutation.
- **Shell tool environment** — On Unix the `Shell` tool (aliases `Bash`/`sh`/`pwsh`) spawns `/bin/bash -c`; on Windows it spawns `pwsh -NoProfile -NonInteractive -Command`. Children start with an environment rebuilt from an allowlist (`PATH`, `HOME`, `USER`, `SHELL`, `TERM`, `LANG`, `LC_*`, `XDG_*`, toolchain homes, plus Windows system/profile variables such as `SYSTEMROOT`, `USERPROFILE`, `TEMP`, `TMP`, `PATHEXT`, `COMSPEC`, `APPDATA`, `LOCALAPPDATA`, and `PSMODULEPATH` on Windows; matching is case-insensitive on Windows). A variable Kervan has never heard of is **not** inherited, so a `CFLAGS`/`RUSTFLAGS`-driven build that worked before can fail inside the Shell tool. Add the names you need, effective immediately and without a restart:

  ```text
  /config set bash_env_allowlist '["CC","CFLAGS","RUSTFLAGS"]' --confirm
  ```

  Credential and loader names (`*_API_KEY`, `*_TOKEN`, `SSH_AUTH_SOCK`, `KUBECONFIG`, `LD_PRELOAD`, `BASH_ENV`) can never be re-enabled; point the tool at its own config instead (e.g. `~/.kube/config` for `kubectl`). The daemon prints a startup warning naming any build variable that is set but will not be inherited — it goes to systemd's journal (`journalctl --user -u kervan.service`) when systemd-managed, or `<state root>/logs/daemon.log` when detached.

---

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

`KERVAN_TRUST_WORKSPACE=1` is a **daemon-startup one-shot only** — it does not affect CLI invocations. See [INTERNALS.md](INTERNALS.md) §14 for the registry semantics and gate points.

### How the daemon shuts down gracefully

When the daemon receives a shutdown signal (SIGTERM/SIGINT or Windows SCM Stop):

1. It triggers `persist_all()` — writing all active sessions to `~/.kervan/sessions/`
2. It exits safely

**Sessions are not lost**: after the daemon restarts, sessions are automatically restored from disk (message history + memory summaries).

---

## 4. Starting Each Frontend

> **All frontends share the same daemon.** No matter which frontend you send messages from, they all go through the same IPC and see the same sessions.

### 1. CLI (terminal chat, most common)

```bash
kervan                  # connects to the daemon by default (auto-forks if not running)
kervan --sandbox docker # Docker sandbox mode
kervan --think          # enable extended thinking
kervan --vim            # Vim mode
kervan --debug          # debug mode
```

**Exit**: type `/exit` or press `Ctrl+C`

### 2. Web (browser chat)

```bash
kervan-web              # defaults to http://localhost:8080
kervan-web --port 9090  # custom port
```

Open `http://localhost:8080` in your browser. **Exit**: `Ctrl+C`

### 3. Telegram Bot

```bash
kervan-telegram         # long-running process that listens for Telegram updates
```

**Prerequisite**: `telegram.token` is configured in `~/.kervan/config.json`.
**Optional egress proxy**: set `telegram.proxy` in `~/.kervan/config.json` to route
ALL Telegram traffic (Bot API and file downloads) through a proxy. Supported proxy
URLs: `http://`, `https://`, `socks5://`, `socks5h://` (credentials may be embedded).
Without the knob the standard `HTTPS_PROXY`/`https_proxy` environment variables apply
(honoring `NO_PROXY` for `api.telegram.org`); with neither, the gateway connects
directly. A malformed proxy URL stops the gateway at startup with an actionable error.
**Exit**: `Ctrl+C`

### 4. Feishu Bot

```bash
kervan-feishu           # long-running process that listens for Feishu events
```

**Prerequisite**: Feishu app credentials are configured.
**Exit**: `Ctrl+C`

### 5. WhatsApp

```bash
kervan-whatsapp         # long-running process
```

**Prerequisite**: `whatsapp.phoneNumber` is configured in `~/.kervan/config.json`.
**Exit**: `Ctrl+C`

---

## 5. Useful Slash Commands (shared by the CLI)

```
/help        Show all commands
/tokens      (CLI-only) Show token usage (terminal token counter UI)
/cost        (CLI-only) Show cost estimate (terminal unit-pricing calculator)
/memory      Memory system info (/memory list to view entries)
/model       Current model configuration (API keys masked automatically)
/config      View or reload configuration: /config [reload|show]
/session     Session info and listing: /session [list|info]
/projects    Project navigation: /projects [list|status|<id>] (list marks the active project)
/home        Switch back to Home HQ (remembers the previous project session)
/back        Return to the previous project session after /projects or /home
/health      Tool health overview (/health all for every tracked tool)
/rate        Rate the last interaction (good|bad|neutral) for preference data
/evolution   Trajectory attribution: /evolution [stats [--json]|candidates [--limit N]|export --out <path>] (gateways: candidates only)
/telemetry   (CLI-only) Telemetry recording: /telemetry [status|on|off|stats|trends|events|export] (local telemetry DB; also `kervan telemetry`)
/search      Search conversation history: /search <query> [limit]
/find        Omni-discovery across memory, decisions, and deliverables: /find <query> [--scope all|memory|deliverable|decision|incident] [--cross-project] [--limit N]
/export      Export transcript to Markdown: /export [path]
/spec        Spec workflow: /spec list|new|edit|show|status|run
/status      Daemon connection & session overview
/tasks       Full alias of /task (run|list|status|stop)
/clear       Clear conversation context (clears the terminal screen in the interactive CLI)
/exit        (CLI-only) Exit terminal REPL
```

> **`/task` subcommand arity (gateway surfaces, `CommandBridge`)**: on chat
> gateways, the reserved words are recognized only at exact arity — `list`
> (1 token), `status <id>` (2), `stop <id>` (≤2), and `run <desc>` (≥2);
> a bare `/task status` (1 token) returns a missing-argument error. Any other
> shape falls through to **task creation**, so `/task list` lists tasks while
> `/task list the pending invoices` creates a task titled "list the pending
> invoices". Quote or reword descriptions that begin with a reserved word.
> (In the CLI, `/task` only dispatches `run|list|status|stop` and prints
> usage for other subcommands.)

### One-shot subcommands (no REPL)

Every subcommand below is dispatched before the session path, so none of them
opens a session, costs a model call, or trips the workspace trust gate. Each one
answers `kervan <command> --help` with its **own** usage — never the top-level
help — and exits 0:

```bash
kervan init [--preset <id> ...]     # interactive / scripted provider setup (alias: onboard)
kervan doctor [--probe]             # local diagnostics; --probe is a free metadata call
kervan diag [--json] [--timeout N]  # pre-handshake daemon & process diagnostic probe
kervan health [all] [--json]        # daemon tool health (exit 1 if a tool is Disabled)
kervan sessions [--json]            # live daemon sessions (read-only snapshot)
kervan model <list|set <sid> <m>>   # list models or switch any live session's model
kervan status [--json]              # daemon uptime + last crash (pre-handshake health)
kervan telemetry [command]          # stats [--since] | trends | events | export | on | off
kervan mesh [command]               # fleet mesh: status|peers|scan|pending|pair|approve|…
kervan evolution [command]          # trajectory attribution: stats [--json] | candidates [--limit N] | export --out <p>
kervan skills [command]             # skills scan/install: status [--json] | install --bundled
kervan trust add|list|revoke        # workspace trust registry (add --scope full|read-only)
kervan config reload                # re-read the global config in a running daemon
kervan completion <bash|zsh|fish>   # print a shell completion script
```

`kervan --help` / `-h` prints the top-level help, `kervan --version` / `-v` the
version. `kervan trust --help` and `kervan skills --help` forward to
`kervan-core`, which owns their authoritative usage text.

Bare command-shaped words that are not known subcommands (matching
`^[a-z][a-z0-9._-]*$`, such as a typo like `kervan statuss`) are rejected before
contacting the daemon with `unknown command` and exit code `2` rather than being
submitted as prompts; pass `-p` / `--prompt` to send a single bare word as a
prompt, or quote multi-word positional prompts (`kervan "Explain this project"`).

Shell completion is generated by the CLI itself, from the same command table
`kervan --help` renders, so it cannot advertise a subcommand the binary does not
dispatch. It completes subcommands only (flags are parsed ad hoc and are not
completed). Load it per shell, or write it to the shell's completion directory:

```bash
eval "$(kervan completion bash)"     # bash: current shell only
eval "$(kervan completion zsh)"      # zsh: current shell only
kervan completion fish | source      # fish: current shell only

kervan completion bash > /etc/bash_completion.d/kervan                     # bash, persistent
kervan completion zsh  > "${fpath[1]}/_kervan"                             # zsh, persistent
kervan completion fish > ~/.config/fish/completions/kervan.fish           # fish, persistent
```

An unknown shell (`kervan completion powershell`) prints the usage on **stderr**
and exits 2 with nothing on stdout, so a wrapper that forwards `$SHELL` cannot
silently `eval` an empty script.

The daemon's tool health is also queryable without the REPL:

```bash
kervan health            # one-shot tool health summary (exit 1 if a tool is Disabled)
kervan health all --json # full per-tool table as raw JSON
```

`kervan sessions` answers "what is running, where and for whom" in one read-only
call: each live session's kind, cwd, model, attached clients, turn-busy flag and
last activity, plus a bounded set of persisted sessions. It never submits a
message or costs a model call; connecting only attaches this CLI as a
short-lived client:

```bash
kervan sessions          # compact table
kervan sessions --json   # raw sessionsList payload
```

The daemon also serves a pre-handshake `health` RPC (uptime, version, live
sessions, attached clients, retention counters, crash summary) for the case where
the session path itself is wedged. It carries no per-session workspace data.

`kervan status` is the reader for that RPC — the one command that still answers
when a session handshake hangs:

```bash
kervan status          # uptime, retention counters, last crash
kervan status --json   # raw health payload
```

```text
Daemon: up 3h · v2026.12.2 · 2 sessions live, 1 clients attached
Retention: 7 archived (last 2026-11-30T06:00:00+00:00)
Last crash: 2026-11-30T21:06:50+00:00 · pid 4242 · v2026.12.2 — deliberate crash
  2 crash artifact(s) on disk
```

For deeper live diagnostics:

- `kervan diag [--json] [--timeout <ms>]` sends a pre-handshake `health` probe with a strict deadline (default `2500ms`), reporting process stats (RSS, CPU, open FDs, threads, windowed `cpu_pct`, event-loop lag and `runtime_starved`), stalled-turn counts, overdue-tool counts, the bounded recent-stalls ring, the daemon pid from the health payload, and local client facts (the probe's own `cli pid` is labelled separately); it exits `1` explicitly if a wedged daemon does not reply in time.
- On Unix, sending `SIGUSR1` (or `SIGQUIT`) to the daemon atomically overwrites `<state root>/diag/task-dump.json` with a secret-scrubbed snapshot of active sessions, turn progress, and recent tools (no prompt text or config secrets).
- The web gateway also includes a read-only **Live** panel (`sessionsList`) displaying per-session busy/stalled state and token/cost totals.

When the daemon panics, the panic hook writes
`<state root>/crash/<timestamp>-<pid>.json` (version, pid, timestamp, message,
role, backtrace) — for the daemon and for any other `kervan-core` run, since the
hook is installed before argv dispatch. The state root is fixed at install time,
and artifacts written by an injected test hook carry `role: "test"`; the reader
ignores those, so a test panic never shows up as an operator crash. The next
daemon start scans that directory,
logs one line naming the newest fault (only while that artifact is one no boot
has reported yet, so an old crash is not re-warned on every restart), and
rotates older _already-announced_ artifacts past the newest 32 files into
`crash/archive.jsonl` (unannounced artifacts are never removed). `health` and
`kervan status` re-scan `crash/` on demand so sibling one-shot crashes show up
without a restart, and flag `scan_truncated` if the directory exceeds 4096
entries.

The skill catalog is a **local filesystem scan**, so it is reachable without a
daemon too (argv is forwarded verbatim to `kervan-core skills …`; warnings stay
on stderr, so `--json` output is pure):

```bash
kervan skills status                        # what the catalog scans, per scope
kervan skills status --json --cwd <path>    # machine-readable scan of <path>
kervan skills install --bundled --source .kervan/skills  # (re)install the bundled set
```

`kervan telemetry` queries the daemon's telemetry store through the same
pre-handshake `RecoveryRpc` path (no session opened, no raw `sqlite3` required).
`stats` also renders lifetime Shell usage (per-program invocation counts and
shape totals) from the `shell_usage` counters (#886), which are not `since`-filtered:

```bash
kervan telemetry stats --since 24h [--json]     # turns (with failed/aborted), tokens, cost, shell usage
kervan telemetry trends --days 7 [--json]       # daily breakdown
kervan telemetry events --count 50 [--since 1h] # DLP-scrubbed turn & tool-health stream
kervan telemetry export --format json [--out path]
kervan telemetry on | off                       # toggle runtime recording
```

---

## 6. Verifying the daemon Is Running

### Linux

```bash
ls -la $XDG_RUNTIME_DIR/kervan.sock
systemctl --user status kervan
```

### macOS

```bash
ls -la /tmp/kervan-sockets/kervan.sock
launchctl list | grep kervan
```

### Windows

```powershell
Get-Service KervanDaemon
# LocalSystem service rendezvous dir (CurrentUser mode uses %TEMP%\kervan-sockets)
Get-Content 'C:\ProgramData\kervan\sockets\kervan.json'
node C:\path\to\kervan\ts-ipc\dist\kervan.mjs health
```

Run the probe from an elevated terminal unless the install pinned your SID
(`KERVAN_PIPE_CLIENT_SID`, #906): the LocalSystem daemon's pipe DACL admits
only Administrators tokens plus that SID, so other standard-session connects
fail with `connect EPERM`.

### Where are the logs?

- **systemd user unit (`JOURNAL_STREAM` / `INVOCATION_ID` set)**: `kervan-core --daemon` keeps stderr attached to journald instead of diverting it to tmpfs, so `journalctl --user -u kervan.service --since -1h` shows daemon logs directly (`log_sink: "journal"`).
- **Detached / non-systemd daemon (including Windows Service)**: stderr writes to `<state root>/logs/daemon.log` (`$KERVAN_HOME/logs/daemon.log` or `~/.kervan/logs/daemon.log`), rotated on startup and lazily past 8 MiB during `health` / `sessionsList` probes across 3 generations (`.1`..`.3`) — never `/run/.../kervan.log` tmpfs.
- Run `kervan doctor` or inspect `health` / `sessionsList` (`log_sink`, `log_path`, `log_bytes`, `log_rotated_at`) to see the active sink and size.

---

## 7. Directory Layout

```
~/.kervan/
├── bin/
│   ├── kervan-core              # Rust daemon binary
│   └── kervan-team                  # Multi-agent team workbench & live cockpit
├── package.json                  # mini npm workspace root
├── package-lock.json
├── tsconfig.base.json
├── node_modules/                 # hoisted dependency tree (shared by all workspaces)
├── ts-ipc/                       # CLI source
├── gateways/                     # Gateway surfaces
│   ├── web/                      # Web gateway
│   ├── telegram/                 # Telegram gateway
│   ├── feishu/                   # Feishu gateway
│   └── whatsapp/                 # WhatsApp gateway
├── docs/                         # Documentation (USAGE.md and topic guides)
├── config.json                   # Configuration file (model_profiles)
├── memory.jsonl                  # Global long-term memory (single JSONL file)
└── sessions/                     # Session persistence
    ├── registry.json             # session index
    ├── <session-id>.json         # individual session state
    ├── <session-id>.jsonl        # transcript; compaction rewrites it, and the
    │                            #   maintenance pass bounds it to session_transcript_max_bytes
    └── archive/                  # sessions inactive > session_retention_days (default 7)
                                  #   moved here whole; not resumable; pruned after
                                  #   session_archive_max_days (default 30)
```

---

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
has a running team; use `/project status` to confirm, then stop the team first.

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

## 9. Troubleshooting

### daemon fails to start

```bash
# Check whether the socket file is occupied (stale socket)
ls -la /run/user/$(id -u)/kervan.sock

# If it is a stale socket (daemon dead but the file remains), delete it
rm /run/user/$(id -u)/kervan.sock

# Start again
systemctl --user restart kervan      # Linux
launchctl start com.kervan.daemon    # macOS
Start-Service KervanDaemon           # Windows
```

### Client cannot connect to the daemon

```bash
# 1. Confirm the daemon is running
systemctl --user status kervan

# 2. Confirm the socket file exists
ls -la /run/user/$(id -u)/kervan.sock

# 3. Check the logs
journalctl --user -u kervan -f                 # Linux systemd unit (journald)
tail -f ~/.kervan/logs/daemon.log              # Detached daemon (or $KERVAN_HOME/logs/daemon.log)
tail -f ~/Library/Logs/kervan-daemon.err.log   # macOS launchd
Get-EventLog -LogName Application -Source KervanDaemon  # Windows Service events
```

### Lost sessions

```bash
# Check the persistence files
ls ~/.kervan/sessions/

# Check the index
cat ~/.kervan/sessions/registry.json | python3 -m json.tool

# The daemon automatically runs load_from_disk() at startup; manual recovery is usually unnecessary
```

### API key not taking effect

1. Check `model_profiles.*.api_key` in `~/.kervan/config.json`
2. If using environment variables, check `ANTHROPIC_API_KEY` / `OPENAI_API_KEY`
3. Precedence: `api_key` in `config.json` > environment variables

---

## 10. Uninstallation

### Remove clients only (keep the daemon and configuration)

```bash
rm ~/.local/bin/kervan* ~/.local/bin/kervan-team
rm -rf ~/.kervan/ts-ipc ~/.kervan/gateways
```

### Full uninstall

```bash
# 1. Stop and remove the service
systemctl --user stop kervan
systemctl --user disable kervan
rm ~/.config/systemd/user/kervan.service
systemctl --user daemon-reload

# 2. Delete the install directory and configuration
rm -rf ~/.kervan/
rm ~/.local/bin/kervan*
```

---

## 11. Further Documentation

- [systemd service installation](../deploy/systemd/README.md)
- [launchd service installation](../deploy/launchd/README.md)
- [Windows Service installation](../deploy/windows/README.md)

---

**Version**: v2026.12.2  
**Last updated**: 2026-12-22

## See also

- [Multi-agent teams](TEAMS.md)
- [Configuration reference](CONFIGURATION.md)
- [Features & command reference](FEATURES.md)
- [Permission system](PERMISSIONS.md)
- [Operations runbook](OPERATIONS_RUNBOOK.md)

## What `install.sh` installs, and where (#372)

`./install.sh` builds the Rust core and then lays everything into
`${KERVAN_HOME:-$HOME/.kervan}`:

| `bin/kervan-core`, `bin/kervan-team` | Rust daemon/team binaries, installed `0755` |
| `bin/*.prev` | the binary each install replaced (manual rollback) |
| `ts-ipc/`, `gateways/*` | CLI bundle + gateway sources |
| `skills/` | the first-party built-in skills (see below) |
| `skills/.kervan-bundled.json` | installer marker (provenance + edit protection) |
| `fixtures/` | DAG templates used by the test suite |
| `workspace/` | isolated scratchpad workspace (`chmod 700`) |
| `docs/` | documentation copies |

The binaries are installed by `scripts/install-binary.sh`: a staged copy, `chmod 0755`, then a rename, with the replaced file kept as `<binary>.prev`. The mode is fixed rather than derived from your `umask` on purpose — the CLI's `verifyCoreBinary` refuses a group- or other-writable binary and tells you to `chmod go-w` it, so an installer that honoured `umask 002` would ship a tree its own CLI rejects (#712). To roll back, `mv` the `.prev` file over its successor.

### What a reinstall removes, not just rewrites (#773)

The copy rules and the prune that follows them both live in
`scripts/install-workspace-pkg.sh` (`install.sh` calls it once per workspace
package). They share one file on purpose: the list that drives the copy is the
list the prune compares against, so "installed" and "allowed to stay" cannot
drift apart. The reason they must not drift is that `cp`/`cp -r` only ever
merges — a file deleted upstream would survive every future install, and a
surviving _module_ is not inert: ESM/TS resolution never consults the repo, so
a stale copy can satisfy an import the repo has already deleted and boot fine
while a fresh checkout could not. That fails toward a false green, so each
package is installed from an explicit set and everything else under it is
removed:

| In the install set                                                                                                                                | Removed from the destination                                                                                                                           |
| ------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `*.ts` / `*.tsx` / `*.d.ts`, excluding `*.test.ts` and `*.test.tsx`, and excluding anything under `node_modules/` or `dist/`                      | test files a pre-#773 installer left behind, retired modules, pre-rebrand scripts                                                                      |
| `package.json`, `tsconfig.json`                                                                                                                   | local tool state (`.mimosa/`), files the repo no longer ships                                                                                          |
| `public/`, `scripts/`, `patches/` — copied wholesale, so whatever they hold is in the set (a `*.test.ts` under `scripts/` is therefore installed) | —                                                                                                                                                      |
| `dist/` — the destination copy is deleted first and rebuilt                                                                                       | a `dist/` the repo has stopped shipping (the launcher prefers `ts-ipc/dist/kervan.mjs` when present, so it would otherwise keep running an old bundle) |

`node_modules/` is outside the set: the enumeration sees it, the prune removes
nothing inside it. The
per-workspace tree (`gateways/web/node_modules/jsdom` and friends) is deleted and
re-mirrored by `scripts/install-ts-deps.sh` on every install — that mirror is
unconditional, unlike the root tree's, which is refreshed only when the lockfile
moved or the tree is missing. So a stale dependency is replaced by the mirror,
not reported line by line.

A leftover that cannot be removed (root-owned residue from an earlier install,
a read-only directory) is reported as `⚠️  could not remove …` and the install
continues: failing the whole run over a stale file is worse than leaving it, and
the summary line then reads `(pruned N stale file(s), M could not be removed)`.
Two other failure kinds are named in the same summary instead of aborting the
install: `M could not be removed` (a leftover the operator has to fix) and
`some paths unreadable` (part of the package could not be enumerated, so stale
files may remain there — the warning on stderr says which package). Both can
appear together.

An interrupt (`Ctrl-C`, `SIGTERM`) ends the run with status 130 rather than
resuming it: the prune's membership list lives in a temp file, so continuing
after cleanup would delete the files it was meant to keep. Nothing is rolled
back, and the next run recomputes the same set, so re-running converges. The
emptied-directory pass is best effort and never touches `node_modules`. Every
removal
prints `  pruned stale <package>/<path>` (two leading spaces) and the package
summary becomes `✓ <package> → <dst> (pruned N stale file(s))`, so a log answers
"why is this file gone". A reinstall where nothing changed prints neither: the
set and the destination already agree.

What is installed is therefore predictable from one place: anything under a
workspace package that is _not_ in the table above is absent after an install,
whether upstream still has it or not.

### Prune controls, retired gateways, and totals (#778)

`./install.sh` accepts three flags. An unrecognised argument is rejected with a
`usage:` line instead of being silently ignored, so a typo cannot quietly turn
into a full deleting install:

| Flag                                      | Effect                                                           |
| ----------------------------------------- | ---------------------------------------------------------------- |
| `--force-deps` (`--reinstall-deps`, `-f`) | refresh the dependency trees (unchanged)                         |
| `--dry-run`                               | print every removal with a `(dry run)` suffix and remove nothing |
| `--no-prune`                              | skip the removals; report how many files would have been removed |

Both prune flags govern the removals only: the install still copies sources
and rebuilds `dist/`. They reach `scripts/install-workspace-pkg.sh` as
`KERVAN_INSTALL_DRY_RUN=1` / `KERVAN_INSTALL_NO_PRUNE=1`; the per-package
summary becomes `(dry run: N stale file(s) would be pruned)` or
`(skipped N stale file(s))` respectively.

A gateway the repo no longer ships is pruned as well. After the five workspace
copies, `scripts/install-prune.mjs` walks `$KERVAN_HOME/gateways/*` and removes
a directory only when it is **not** one of `telegram`, `web`, `feishu`,
`whatsapp` **and** its `package.json` `name` starts with `kervan-` — the marker
that an installer, not you, created it. A neighbour with any other package
name, or a directory with no readable manifest, is left alone. Removals are
reported as `  pruned stale gateways/<name>` with the same `(dry run)` suffix
or no-prune census as file prunes. The older flat `$KERVAN_HOME/kervan-*`
cleanup is unchanged.

Totals are not parsed from the human-facing summaries. Each helper appends a
machine-readable `files=… gateways=… stuck=… unreadable=…` line to a temporary
side-channel file, and the final banner prints one aggregate after
`Installation complete!`:

```text
  Prune totals: 3 stale file(s) removed, 1 retired gateway(s) removed, 0 could not be removed, 0 unreadable
```

In dry-run/no-prune mode the same line says `would be removed` / `skipped`
and carries the `(dry run)` / `(no prune)` marker. `could not be removed` and
`unreadable` are carried through from the per-package summaries.

### The skills step

Step 7 no longer `cp -r`s the tree. It runs the same installer the Windows
path uses:

```bash
KERVAN_HOME="$INSTALL_DIR" kervan-core skills install --bundled \
  --source "$SCRIPT_DIR/.kervan/skills"
```

So a reinstall **keeps your edits**: a bundled skill you modified is skipped
and backed up under `skills/.bundled-backup/<timestamp>/`, and the rest is
reported as `builtin` in `kervan skills status`. `--force-bundled` overwrites
everything:

```bash
~/.kervan/bin/kervan-core skills install --bundled \
  --source ~/.kervan/skills-cache --force-bundled   # or point at a fresh checkout
```

If the subcommand itself fails (e.g. a broken binary), `install.sh` prints a
loud `⚠️` block and only seeds `skills/` with `cp -R` **when that root is empty
or absent**. A populated root is left untouched (it warns and skips, exactly
like `deploy/windows/install.ps1`), so a failed upgrade can no longer silently
destroy your skills. **In that fallback path there is no marker**: skill-edit
protection and provenance are NOT active. Re-run the installer once the cause is
fixed.

`skills install --bundled` itself is hardened (#377, #379): it holds
`skills/.kervan-bundled.lock` for the whole run, stages every skill in
`<name>.kervan-stage-<pid>` before renaming it into place (an interruption or a
second concurrent run leaves each skill either the old content, absent for an
instant, or the new content — never truncated and never a mix of the two), and
refuses — non-zero exit, marker byte-identical — when the `--source` tree yields
no skills at all. If a run is interrupted after the skills were swapped in but
before the marker was rewritten, the next run notices that the content on disk
is already the shipped content, records it and reports `current`, so a crash
never freezes a skill behind a false `preserved`.

### Overriding a built-in skill safely

Put your version at `<repo>/.kervan/skills/<name>/SKILL.md` (project scope wins
over the brand-home copy), or run the installer with `--force-bundled` and
accept that later reinstall is not protected for that entry.

## Desktop shell (experimental, #1240)

`kervan-desktop` is a Tauri v2 window that loads the same `ui/` bundle as
`kervan-web` and talks to `kervan-core` directly over its UDS/named-pipe IPC —
no localhost HTTP/WebSocket hop and no browser cookie flow. The daemon must be
running; the shell auto-discovers the newest live daemon (fixed socket first,
legacy meta-directory scan as fallback, same seam as the web gateway) and shows
the connection state in the window title, in the UI status line, and in the
system tray (a disabled status menu item — "Daemon connected (pid N)" or
"Daemon not connected" — plus Show/Quit; left-clicking the tray icon
shows/focuses the window; closing the window still exits the app). Window
bounds and maximized state persist across launches in
`<state root>/desktop-window.json`. Attachments use the native OS file picker
(images or PDF/DOCX, opened Rust-side; picked files are read under a 25 MB
desktop cap and then staged through the same classification and refusal
notices as the web flow — documents still cap at 10 MB there).

```bash
# Linux build prerequisites (Debian/Ubuntu): WebKitGTK 4.1 + GTK 3 dev files
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev librsvg2-dev libayatana-appindicator3-dev

npm ci
npm run build:ui                       # the bundle Tauri embeds (ui/dist)
cargo run -p kervan-desktop            # dev run (needs a display)
cargo build --release -p kervan-desktop # release binary
npm install --global @tauri-apps/cli@2.13.1 # bundle CLI, tracks the pinned tauri crate
tauri build                            # installers for this OS (see below)
```

For frontend development with the shell, run `npm run dev -w kervan-ui` (Vite
on port 5173, matching `tauri.conf.json` `devUrl`) and start the shell against
it. CI builds and bundles the shell on Linux, macOS, and Windows
(`.github/workflows/desktop.yml`): deb/rpm on Linux, app/dmg on macOS, and
msi/nsis on Windows (the explicit target list in `tauri.conf.json` — no
AppImage, whose linuxdeploy step needs FUSE the runners cannot offer
reliably), uploading each OS's bundles as workflow artifacts. Known limitation: a daemon that dies while
the shell is open flips the tray/window status on the next reconnect attempt
rather than instantly. Desktop bundles use the Kervan emblem icons in
`kervan-desktop/icons/`.

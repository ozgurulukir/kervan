<p align="center"><img src="assets/logo.svg" width="120" alt="Kervan"></p>

# ⛵ Kervan v2026.12.2

**An AI coding agent with persistent memory, multi-client access, multi-agent teams, a distributed fleet mesh, and experimental self-improvement.**

---

## Documentation

**Using Kervan**

- [Usage guide](docs/usage/README.md) — install, first run, daily workflow
- [Features & command reference](docs/features/README.md) — feature walkthrough, CLI/Telegram commands, cron examples
- [Configuration reference](docs/configuration/README.md) — `config.json`, model profiles, knobs
- [Permission system](docs/permissions/README.md) — tool permissions, channels, ask timeout, grants
- [Multi-agent teams](docs/teams/README.md) — DAG workflows, multi-agent teams, multi-project fleet dispatch, hybrid cockpit, slash commands
- [Event-driven wake-ups](docs/operations/event-wakeups.md) — event subscriptions, webhook triggers, completion hooks
- [SmartUI](docs/smartui/README.md) — rich in-chat UI components with live data binding for the web gateway

**How it works**

- [Engine internals](docs/internals/README.md) — query loop, tool execution, memory architecture
- [Important files tour](docs/reference/important-files.md) — annotated map of the codebase

**Operating**

- [Operations runbook](docs/operations/runbook-startup.md) — running, monitoring, troubleshooting
- [Release process](docs/operations/release-policy.md) — versioning and release flow
- [Security & trust model](SECURITY.md) — workspace trust model, vulnerability reporting
- [Contributing](CONTRIBUTING.md) — workflow and conventions
- [Changelog](CHANGELOG.md) — notable changes per release

---

<a name="english"></a>

## What is Kervan?

Kervan is an open-source AI coding agent with a Rust core engine, persistent memory, local multi-client session sharing, multi-project fleet management, a cron scheduler, and experimental self-improvement features. It runs as a single global daemon on your machine, managing multiple project sessions simultaneously. Your terminal, Telegram, WhatsApp, Feishu, and the Web UI can connect to this daemon — each routed to a project session or central Home HQ, orchestrating background teams and natural language dispatch across repositories. Paired machines join an encrypted **Fleet Mesh** for remote team dispatch, an agent mailbox, federated search, and content-addressed artifact transfer.

Kervan can retain selected knowledge about you and your projects over time. Self-improvement features are heuristic and should be reviewed by the user.

**Features at a glance**

- **Persistent memory** — per-project + global memory injected into every session; cross-session full-text search (SQLite FTS5)
- **One daemon, every surface** — CLI, Telegram, WhatsApp, Feishu, and the Web UI share sessions and stream tool calls live
- **Multi-agent teams** — DAG-orchestrated background teams with budgets, deliverables, and Home-HQ dispatch into any registered project
- **Fleet Mesh (distributed)** — Ed25519 node identities, Noise XX channels, LAN discovery: remote team dispatch, agent mailbox, federated search, CAS artifact transfer
- **Automation** — cron scheduler, event-driven wake-ups (`team.completed`, webhooks, completion hooks), background task tools
- **Asset catalog & omni-search** — event-sourced deliverable catalog with freshness and root-cause ("why") analysis; `/find` unifies memory, catalog, and mesh search
- **Document Q&A** — PDF, DOCX, and image uploads in chat or via `@file` attachments; multimodal understanding
- **Extensible** — MCP client (stdio/HTTP/SSE), markdown skills, directory plugins, Anthropic + any OpenAI-compatible model with fallback chains
- **Safety** — tool permission gate, sandboxed execution (Bubblewrap/Docker), prompt-injection detection, workspace trust gate
- **Self-evolution (experimental)** — trajectory recording, skill auto-generation and improvement, DPO/RLHF-ready training-data export

Detailed feature walkthrough and command reference: [Features & Command Reference](docs/features/README.md).

## Monorepo Layout & Workspace Map

Kervan is structured as a monorepo combining a Rust daemon with a single-root Node.js/TypeScript workspace:

```text
.
├── kervan-core/          # Rust daemon & CLI binaries (kervan-core, kervan-team)
├── kervan-web/           # Rust Axum web gateway (kervan-web, workspace member)
├── kervan-desktop/       # Tauri v2 desktop shell (loads ui/dist, direct IPC)
├── Cargo.toml            # Root Cargo workspace: shared lockfile, profile, lints
├── ui/                   # Shared SolidJS frontend (kervan-ui) for Web & Desktop
├── ts-ipc/               # Shared IPC client library (kervan-ipc) and CLI
├── gateways/             # Surface-specific chat gateways
│   ├── telegram/         # Telegram bot gateway (kervan-telegram)
│   ├── feishu/           # Feishu/Lark bot gateway (kervan-feishu)
│   ├── whatsapp/         # WhatsApp gateway (kervan-whatsapp)
│   └── web/              # Legacy web wrapper & export tests (runtime is kervan-web/)
├── docs/                 # Technical documentation & operational runbooks
├── Makefile               # Shortcuts for setup, testing, formatting, and running
├── install.sh             # Canonical installer script (Linux / macOS)
└── install.ps1            # Canonical installer script (Windows)
```

## Support Matrix

| Client/platform | Status       | Verified scope and limitations                                                                                                                                                                                                                                                                                                                             |
| --------------- | ------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| CLI             | Supported    | Unix-socket IPC, project sessions, tools, and streaming; see [`ts-ipc/cli.ts`](ts-ipc/cli.ts) and [`ts-ipc/client.test.ts`](ts-ipc/client.test.ts).                                                                                                                                                                                                        |
| Telegram        | Supported    | Allowlisted chats and command gateway; see [`gateway.ts`](gateways/telegram/src/gateway.ts) and [`authorization.ts`](gateways/telegram/src/authorization.ts). Provider credentials and network access are required.                                                                                                                                        |
| WhatsApp        | Supported    | Allowlist/rate-limit gateway; see [`allowlist.test.ts`](gateways/whatsapp/src/allowlist.test.ts). Baileys session credentials are local and provider behavior is external.                                                                                                                                                                                 |
| Feishu          | Supported    | Exact chat allowlist, command gateway, and interactive permission cards; requires the official [`lark-cli`](https://github.com/larksuite/cli) on PATH (known-good v1.0.93) — see [`gateways/feishu/README.md`](gateways/feishu/README.md). Provider credentials and network access are required.                                                           |
| Web             | Supported    | Local browser chat UI (`ui/`) served by the Rust Axum gateway (`kervan-web/`), with inline SmartUI cards, right-side split panels, and the catalog graph view.                                                                                                                                                                                             |
| Desktop         | Experimental | Tauri v2 shell (`kervan-desktop/`) loading the same `ui/` bundle over direct UDS/named-pipe IPC to `kervan-core` (no `kervan-web` service needed). CI builds `deb`/`rpm`, `app`/`dmg`, and `msi`/`nsis` bundles in [`.github/workflows/desktop.yml`](.github/workflows/desktop.yml). See [Desktop Shell](docs/usage/desktop-shell.md).                     |
| Linux           | Supported    | Rust daemon and Unix-socket IPC; CI check and test coverage runs on Ubuntu.                                                                                                                                                                                                                                                                                |
| macOS           | Supported    | Rust daemon and Unix-socket IPC; CI platform smoke coverage runs on macOS.                                                                                                                                                                                                                                                                                 |
| Windows         | Supported    | Native named-pipe IPC + `KervanDaemon` service (`deploy/windows/`); WSL2 also works. Platform smoke compiles the windows-only modules on `windows-latest` (service install stays manual) — verify with `deploy/windows/verify-install.ps1`. See [`docs/usage/README.md`](docs/usage/README.md) and [`deploy/windows/README.md`](deploy/windows/README.md). |

Security boundaries are defense-in-depth, not a guarantee that prompts or tool
inputs are safe. Review generated skills before promotion and do not provide
real credentials in examples or test fixtures. Workspaces are gated by an
explicit trust decision — the workspace trust model (registry, scopes,
fail-closed guarantees) is documented in
[SECURITY.md](SECURITY.md#workspace-trust-model), and enabling the gate on an
existing fleet is a runbook procedure in
[Enabling the Trust Gate](docs/operations/trust-gate-and-dependabot.md#enabling-the-trust-gate).

## Installation & Getting Started

### Prerequisites

- **Rust** — the version pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (rustup installs and uses it automatically; the same version is the CI gate) — [rustup.rs](https://rustup.rs)
- **Node.js** (22.19+) — [nodejs.org](https://nodejs.org)
- **ShellCheck** and a **POSIX shell** (`bash`) — the pre-commit hook and CI
  require them; on a host without either, `npm run verify-all` reports the
  `*.sh` steps as skipped with the reason and CI enforces them. On Windows
  native that means Git Bash or WSL.
- **jq** — used by the release version-sync gate; not shipped by stock macOS
- An LLM API key (Anthropic, OpenRouter, or any OpenAI-compatible provider)

### Quick Start (Linux / macOS)

```bash
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
./install.sh
kervan init        # set up your LLM provider (interactive wizard)
kervan             # start chatting
```

The installer builds the Rust core and web gateway (`kervan-core`, `kervan-team`, `kervan-web`), builds the shared SolidJS UI bundle (`npm run build:ui`), installs Node.js dependencies at the npm workspace root (and mirrors them into a self-contained destination so the launchers never need the clone — Unix #743 parity), pre-bundles the CLI (`npm run build:cli`), installs the Rust binaries into `~/.kervan/bin/`, and creates launchers/symlinks (`kervan`, `kervan-web`, etc.) in `~/.local/bin/` (retiring any legacy tsx `kervan-web` launcher, #1255).

`kervan init` walks you through provider setup: pick a preset (Anthropic, OpenAI, OpenRouter, Zhipu GLM, DeepSeek, OpenCode Go, Ollama, or a custom endpoint), enter your API key with hidden input (auto-detected from the environment when present), verify the key with a free metadata call before anything is written, and save an atomically-written, `0600` `~/.kervan/config.json`. Failed verifications never overwrite a working primary profile, and non-interactive flags (`kervan init --help`) support scripted setups.

### Windows

Windows is supported natively: the daemon runs as the `KervanDaemon` service
over named-pipe IPC, and the CLI/gateways meet it on a pinned rendezvous
directory (`KERVAN_SOCKET_DIR`) — no WSL2 needed.

Prerequisites: Windows 10/11 (or Server 2016+), PowerShell 5.1+ (elevation is
needed only for a `-Mode MachineService` install — the default per-user
Scheduled Task needs none), Rust (the version pinned in
[`rust-toolchain.toml`](rust-toolchain.toml)), Node.js 22.19+ and git.

```powershell
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
PowerShell -ExecutionPolicy Bypass -File .\install.ps1 -InstallService
```

`install.ps1` builds the Rust core and web gateway (`kervan-core.exe`,
`kervan-team.exe`, `kervan-web.exe`), installs npm workspace dependencies,
builds `ts-ipc\dist\kervan.mjs`, deploys the TS surfaces and their dependency
trees into a self-contained destination (#930), installs bundled skills,
creates global launchers (`kervan`, `kervan-telegram`, `kervan-feishu`,
`kervan-whatsapp`) plus the native `kervan-web.exe` in
`%USERPROFILE%\.kervan\bin\` (and adds it to your User `PATH`), and — with
`-InstallService` — delegates to
`deploy\windows\install.ps1` to register and start `KervanDaemon`. By default on
interactive desktops (`-Mode Auto`), it installs a per-user **Scheduled Task**
(`ScheduledTask`, #940) running under your own interactive token with no
elevation or password needed — sharing `%USERPROFILE%\.kervan` and Windows
Credential Manager (`gh auth`) directly. Pass `-Mode MachineService` (or
`-RunAs LocalSystem|CurrentUser`) for an elevated always-on Windows Service
(fixing legacy locked `home\.kervan\workspace` ACLs automatically on upgrade,
#939). An already-registered `KervanDaemon` service keeps `MachineService` on
`-Mode Auto` — including the self-elevated upgrade path; switch to a per-user
task only after removing the service with an elevated `deploy\windows\uninstall.ps1`.
Useful flags: `-Mode`, `-SkipBuild`, `-ForceDeps`, `-NoPath`,
`-RunAs`, `-NonInteractive`. Updating is
the same command — `git pull`, then re-run: workspace deps reinstall when
`package-lock.json` drifts, and a non-elevated interactive run offers one UAC
self-elevation when `KervanDaemon` holds the binary lock. The launchers run
only from the destination, so moving or deleting the clone leaves every
installed command working — the repo is needed to build and re-install, not
to run.

For manual step-by-step builds or service-only registration, you can still run
`cargo build --release`, `npm install`, `npm run build:cli`, and
`deploy\windows\install.ps1` directly.

`-ExecutionPolicy Bypass` waives the execution policy for that one invocation
only; the default invocation is not elevated — elevation happens only when a
`MachineService` install or a binary-lock self-elevation re-run requests it. Run it on the clone you just made; for a downloaded release,
`Unblock-File` the script first rather than pasting a Bypass command from
anywhere else.

The installer registers the service (or, by default on interactive desktops,
the per-user Scheduled Task) for auto-start with crash restart and pins
`KERVAN_SOCKET_DIR`, so the service and your user session resolve the same pipe
and discovery metadata; it then prints the pipe name, the config location and
the next steps. The seeding, HOME-pinning and pipe-DACL material below applies
to the elevated `MachineService` install only (the seeding recipe is
`LocalSystem`-specific; `-RunAs CurrentUser` shares your profile) — the
default Scheduled Task shares `%USERPROFILE%\.kervan` and needs none of it.
Under the
`LocalSystem` account the installer also pins `HOME` to
`C:\ProgramData\kervan\home` and `KERVAN_HOME` to its `.kervan` child — the
service gets its own state root, which the user CLI therefore cannot see, so
seed it before the first use (`-RunAs CurrentUser` shares your profile config
directly, but requires your real account password rather than a Windows Hello
PIN and does not work with passwordless Microsoft Accounts):

```powershell
# 1. As yourself, from the repo root: configure a provider.
#    Writes %USERPROFILE%\.kervan\config.json
node ts-ipc\dist\kervan.mjs init

# 2. Elevated: seed the service's state root. LocalSystem only — with
#    -RunAs CurrentUser the config is already shared with your CLI.
$svcHome = 'C:\ProgramData\kervan\home\.kervan'
New-Item -ItemType Directory -Force $svcHome | Out-Null
Copy-Item "$env:USERPROFILE\.kervan\config.json" "$svcHome\config.json"
#    Copy-Item does not keep the source ACL, and C:\ProgramData is readable by
#    every local user, so lock the copied secret down to SYSTEM + Administrators
#    (the file holds a plaintext api_key/telegram token).
icacls $svcHome /inheritance:r /grant:r 'SYSTEM:(OI)(CI)F' 'Administrators:(OI)(CI)F' | Out-Null

# 3. The daemon reads config at startup and does not watch the file, so reload:
Restart-Service KervanDaemon

# 4. New terminal (env vars and PATH reach new shells only; a fresh
#    LocalSystem install pins your SID into the pipe DACL, so a normal
#    terminal connects - installs without the pin need an elevated
#    one, #906).
kervan health
```

The named pipe is created with the daemon token's kernel DACL — under a
`LocalSystem` MachineService that admits only `SYSTEM` and `Administrators`
tokens, so a client from a standard (non-elevated) session fails with
`connect EPERM` (#906). Fresh installs therefore pin the installing user's
SID into the pipe DACL (`KERVAN_PIPE_CLIENT_SID` in the service
environment): your normal terminal connects, other local accounts stay
kernel-denied. Existing installs without the pin — or after installing with
`-RunAs CurrentUser` — follow the rules above (elevated terminals, or the
shared profile of a CurrentUser service).

The service copy is a snapshot: after changing providers or rotating a key in
`%USERPROFILE%\.kervan\config.json`, repeat step 2 and `Restart-Service
KervanDaemon` — editing the user file alone does not update the daemon.

Manage a MachineService install with
`Get-Service`/`Start-Service`/`Stop-Service`/`Restart-Service KervanDaemon`;
a per-user Scheduled Task install uses
`Get-ScheduledTask`/`Start-ScheduledTask`/`Stop-ScheduledTask KervanDaemon`;
re-running `install.ps1` is the upgrade path — but the image lock bites
before the installer: a running `KervanDaemon` holds a kernel image lock on
`kervan-core.exe`, and when the daemon runs from the build output
(`kervan-core\target\release\kervan-core.exe`, the default `DaemonPath` for
a direct `deploy\windows\install.ps1` run — an `-InstallService` install
copies the exe to `%USERPROFILE%\.kervan\bin` instead), the rebuild itself
fails first with `error: failed to remove file ... (os error 5)` — so
`Stop-Service KervanDaemon`, rebuild, then re-run the same
`install.ps1 -InstallService` (its final step starts the service again) —
a per-user Scheduled Task install whose daemon runs from the build output
does the same with `Stop-ScheduledTask KervanDaemon`.
The installer's copy step stays lock-aware for the extracted-asset path
(daemon running from a non-build location): elevated shells stop the
service to release the lock and restart the daemon afterwards, and from a
non-elevated shell an interactive run offers a `[Y/n]` self-elevation
re-run (one UAC prompt; the elevated run stops the service for the copy,
restarts it, and round-trips `health`) while `-NonInteractive` stops there
and tells you to `Stop-Service KervanDaemon` first instead of dying
mid-copy;
`uninstall.ps1` removes the service and keeps your data unless you pass
`-Purge`. Options
(`-RunAs CurrentUser`, `-DaemonPath`, `-NonInteractive`), service account
trade-offs, logs and troubleshooting:
[`deploy/windows/README.md`](deploy/windows/README.md) and
[Windows installation](docs/usage/installation.md#windows-native).

> **Windows service install is not exercised by CI.** The platform smoke matrix
> covers `macos-latest` and `windows-latest` (Linux is covered by the `check`
> and `test` jobs on `ubuntu-latest`): the Windows leg
> compiles the `cfg(windows)` service path and runs the Windows IPC,
> installer-hardening, and self-contained-installer tests, but installing the
> service and running the
> end-to-end battery stay manual — `deploy\windows\verify-install.ps1`
> (elevated: it builds the Rust core, installs, round-trips, restarts, re-installs and finally
> **uninstalls** the service, leaving your data intact). For a passive check of
> a running install, use `node ts-ipc\dist\kervan.mjs health`.

**WSL2 alternative** — a Unix install inside WSL2, run exactly as on Linux:

```powershell
wsl --install        # only if WSL2 is not set up yet
```

```bash
# inside the WSL2 shell
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
./install.sh
```

That daemon is a separate Linux process with its own state root, so pick one
path: do not point a native Windows CLI at a WSL2 daemon, or the reverse.

### Manual Setup & Local Development Workflow

To set up the repository for development without running `install.sh`:

```bash
# 1. Install all dependencies (Rust dependencies + hoisted npm workspaces)
make install
# Or manually:
cargo fetch --locked
npm install

# 2. Build Rust binaries & TS CLI bundle
cargo build --release --locked -p kervan-core
npm run build:cli

# 3. Configure your LLM provider
kervan init   # interactive wizard (recommended) — or use env vars below
export ANTHROPIC_API_KEY=sk-ant-...
# Or for OpenAI-compatible providers:
export ANTHROPIC_API_KEY=your-key
export ANTHROPIC_BASE_URL=https://your-provider.com/v1

# 4. Start the daemon and CLI
make run      # Terminal 1: starts kervan-core daemon
make cli      # Terminal 2: runs interactive CLI connected to the daemon
```

### Verification & Testing Commands

To verify your environment and run tests across workspaces:

```bash
# Run the CI gates that work offline: format, shellcheck, tooling self-tests,
# the file/function-length ratchets, version-sync, lint, typecheck, and tests.
# Steps that need a POSIX shell or shellcheck report a skip if it is missing.
npm run verify-all

# Run Rust test suite for both workspace crates
cargo test --workspace

# Run TypeScript test suites across all workspaces
npm test

# Run quality checks via Makefile
make check-all
```

Full reference: [Configuration Reference](docs/configuration/README.md).

## Architecture

```
┌──────────────┐  ┌──────────────┐  ┌──────────────┐  ┌──────────────┐
│  CLI         │  │  CLI         │  │  Chat GWs    │  │ Web / Desktop│
│  cwd: proj-a │  │  cwd: proj-b │  │ TG·WA·Feishu │  │ (kervan-ui)  │
└──────┬───────┘  └──────┬───────┘  └──────┬───────┘  └──────┬───────┘
       │                 │                 │                 │
       └────────┬────────┴─────────────────┴─────────────────┴───────┘
                │  Unix Socket (IPC) · JSON-RPC 2.0 / NDJSON
       ┌────────┴────────────────────────────────────────────────────┐
       │          Global Kervan Daemon (Rust)                        │
       │          One daemon, multiple sessions                      │
       │                                                             │
       │  ┌────────────┐  ┌────────────┐                             │
       │  │ Session A  │  │ Session B  │                             │
       │  │  (proj-a)  │  │  (proj-b)  │                             │
       │  │ own history│  │ own history│                             │
       │  │ own memory │  │ own memory │                             │
       │  └─────┬──────┘  └─────┬──────┘                             │
       │        └───────────────┬──────┘                             │
       │        ┌───────────────┴────────┐                           │
       │        │  Tool Executor         │                           │
       │        │  Built-in tools        │                           │
       │        └────────────────────────┘                           │
       │  ┌────────────┐  ┌────────────┐  ┌────────────┐             │
       │  │Cron·Wakeups│  │ Evolution  │  │ Teams·Mesh │             │
       │  └────────────┘  │ Engine     │  └────────────┘             │
       │                  └────────────┘                             │
       └──────────────────┬───────────────────┬──────────────────────┐
                          │                   │
              ┌───────────┴────────────┐   ┌──┴─────────────────────┐
              │ Anthropic / OpenAI-    │   │ Fleet Mesh peers       │
              │ compatible API         │   │ remote dispatch ·      │
              └────────────────────────┘   │ mailbox · federated    │
                                           │ search · CAS assets    │
                                           └────────────────────────┘
```

Key design: **one global daemon process manages all projects**. Each project directory gets its own session with independent conversation history and memory. Multiple CLI terminals and Telegram can connect simultaneously — each routed to the correct project session by its working directory. Optional **Fleet Mesh** peers extend the same primitives across machines: remote team dispatch, agent mailbox, federated search, and artifact transfer.

For a deep dive into the query engine, tool execution, permission
system, and memory architecture, see [Engine Internals](docs/internals/README.md).

## Conventions

- Rust: `rustfmt` + `clippy -D warnings` gate every commit via lint-staged.
- TypeScript: prettier + eslint; each workspace package typechecks with `tsc --noEmit`.
- Tests live next to the code: `*.test.ts` (node:test via tsx) for TS, `cargo test` for Rust.

Annotated tour: [Important Files](docs/reference/important-files.md).

## License, Contributing & Security

- **License:** [LICENSE](LICENSE) (MIT; upstream attribution in [ATTRIBUTION.md](ATTRIBUTION.md))
- **Contributing:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **Security:** [SECURITY.md](SECURITY.md) — workspace trust model and vulnerability reporting
- **Changelog:** [CHANGELOG.md](CHANGELOG.md)

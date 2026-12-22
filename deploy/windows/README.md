# Kervan Windows Service

Kervan can run as a Windows Service (or as a per-user scheduled task on interactive desktops) for automatic startup, background persistence, and centralized management. `install.ps1` is the primary Windows onboarding entry point: when registering the service or scheduled task, it pins a **shared rendezvous directory** (`KERVAN_SOCKET_DIR`) so the service (which may run as `LocalSystem`) and CLI/gateway processes in the user session resolve the **same named pipe and discovery metadata**. On interactive desktops, the default (`-Mode Auto`) registers a per-user `ScheduledTask` that **requires no administrator privileges** (#940); `MachineService` is only for headless/boot-persistent deployments.

## Prerequisites

- Windows 10 / 11 or Windows Server 2016+
- PowerShell 5.1+ (administrator privileges are only required for `-Mode MachineService` or uninstalling an already registered service; the default `ScheduledTask` does not require elevation)
- `kervan-core.exe`: repository build output **or** an extracted release asset (see below)
- Node.js 22.19+ (only required for client CLI/gateways; see `engines` in the root `package.json`)

## Obtaining the Daemon Executable

The installer resolves `kervan-core.exe` in the following order:

1. `-DaemonPath <path>` — explicitly specified (build output or extracted release asset)
2. Repository build output: `kervan-core\target\release\kervan-core.exe`
3. `kervan-core.exe` on `PATH`

If none of these are found, the script prints release instructions (download the asset, extract it, and re-run with `-DaemonPath`). Automatic download of release assets is a recorded follow-up; before the first Windows release is published, check the releases page for exact asset filenames.

Development build:

```powershell
cd kervan-core
cargo build --release
```

> If an installed `KervanDaemon` is running directly from the build output (item 2 in the `DaemonPath` resolution order, the default path for source-build installs), the running service holds a kernel image lock on `kervan-core.exe`, and `cargo build --release` will fail at the link step before the installer runs: `error: failed to remove file ...\kervan-core.exe` / `Access is denied. (os error 5)`. Run `Stop-Service KervanDaemon` before rebuilding, then re-run `install.ps1 -NonInteractive` (which restarts the service). The installer's own copy step remains lock-aware for extracted-asset upgrades (where the service runs from a non-build location); see [Upgrading](#upgrading).

## One-Step Install (Recommended)

A regular (non-elevated) PowerShell prompt is enough — interactive desktops default to a per-user `ScheduledTask` with no admin privileges required:

```powershell
cd C:\path\to\Kervan
PowerShell -ExecutionPolicy Bypass -File deploy\windows\install.ps1
```

**Administrator privileges** are only required when explicitly selecting the headless Windows Service (`-Mode MachineService`) or uninstalling an already registered service:

```powershell
cd C:\path\to\Kervan
PowerShell -ExecutionPolicy Bypass -File deploy\windows\install.ps1 -Mode MachineService
```

### Parameters

| Parameter                                   | Description                                                                                                                              |
| ------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `-DaemonPath <path>`                        | Explicitly specify `kervan-core.exe` (build output or extracted release asset)                                                           |
| `-Mode Auto\|ScheduledTask\|MachineService` | Hosting mode: default `Auto` (per-user `ScheduledTask` on interactive desktops; `MachineService` when non-interactive/explicit `-RunAs`) |
| `-RunAs LocalSystem\|CurrentUser`           | Applies only to `-Mode MachineService`, default `LocalSystem` (see "Service Account and Credential Scope" below)                         |
| `-NonInteractive`                           | Fully automated: skips `Read-Host` prompts; replaces existing service/task directly; errors clearly if a password is required            |
| `-Uninstall`                                | Dual-mode flag: delegates to `uninstall.ps1` (forwards `-Purge`)                                                                         |
| `-Purge`                                    | Only with `-Uninstall`: also removes data directories                                                                                    |

> **Interactive desktop default (#940)**: `ScheduledTask` registers a logon scheduled task running as the current operator (`At log on`, `Interactive` token): **no admin privileges or password required**, shares `%USERPROFILE%\.kervan` with the CLI (skipping `MachineService` steps 3–5 for service registration and ProgramData hardening below), and tool shells can natively use Windows Credential Manager (such as `gh auth`). `MachineService` (`LocalSystem`) is intended for headless or boot-persistent servers. When a `KervanDaemon` service is already registered, `-Mode Auto` stays on `MachineService` (including during self-elevated upgrades, #943); to switch to the per-user scheduled task, first run `uninstall.ps1` as administrator to remove the service.

### What the Script Does

1. Locates `kervan-core.exe` using the order above
2. Creates the shared rendezvous directory and sets `KERVAN_SOCKET_DIR` (the scoped environment variable is persisted **only after** service registration succeeds, so aborted/failed installs do not leave stale variables pointing at an empty directory):
   - `LocalSystem` mode: `C:\ProgramData\kervan\sockets`, written to the **Machine** scope
   - `CurrentUser` mode: `<your TEMP>\kervan-sockets`, written to the **User** scope
   - In `LocalSystem` mode, `C:\ProgramData\kervan` is hardened **before** any subdirectories are created: owner `Administrators`, protected DACL granting `SYSTEM` + `Administrators` full control and `Users` read-only (`(OI)(CI)RX` so user sessions can scan discovery metadata `kervan.json` — #831 protects against **writes**, not reads), with inheritance disabled. If the path already exists as a reparse point (junction/symlink) or an unhardened directory with a **foreign owner**, installation **fails closed** with remediation instructions (#831). Junctions hidden inside existing subdirectories also fail closed and name the offending subdirectory. `verify-install.ps1` asserts this in its `HARDENING` step.
   - **Upgrade path**: an existing root directory owned by `SYSTEM`/`Administrators` (created by this installer before #831 — standard users cannot create ProgramData subdirectories owned by those groups) is **hardened in place** and re-checked rather than requiring deletion of the entire directory (which would lose `config.json`, sessions, and skills). Foreign owners and reparse points are still rejected.
3. Registers the service via the binary's built-in `--install-service` (`binPath` properly quoted for spaces, `start=auto`, with description)
4. Configures automatic crash recovery: `sc.exe failure ... actions= restart/5000/...` (restarts after 5 seconds for the first three failures, resets the counter after one stable day)
5. Writes **service-level `Environment`** (`HKLM\...\Services\KervanDaemon\Environment`, merged by SCM on every service start): `KERVAN_SOCKET_DIR` (and in `LocalSystem` mode, `HOME=C:\ProgramData\kervan\home` and `KERVAN_HOME=C:\ProgramData\kervan\home\.kervan` so both resolver families land on the same data root; see below)
6. Starts the service and polls discovery metadata (`kervan.json`) to confirm readiness
7. Prints an installation summary (service status, pipe name, config location, next steps)

### Why `KERVAN_SOCKET_DIR` Is Needed

For `LocalSystem`, `%TEMP%` is `C:\Windows\Temp` and `~` is `systemprofile` — the service writes discovery metadata to `C:\Windows\Temp\kervan-sockets\`, while the user CLI scans its own `%TEMP%\kervan-sockets\` and never finds it. Pinning `KERVAN_SOCKET_DIR` makes both `kervan-core` (`paths::socket_dir`) and `ts-ipc` (`getSocketDir`) prefer that variable on all platforms, guaranteeing the service and clients meet at the same directory and pipe. When unset, Unix behavior is unchanged (Linux's fixed socket remains rooted at `$XDG_RUNTIME_DIR`).

Similarly, the service's config/trust/memory home is pinned via service-level `HOME` **and** `KERVAN_HOME`: `brand::home_opt()` returns `KERVAN_HOME` verbatim (trimmed), and all state paths (memory, cron, evolution, sessions, etc.) go through the same resolver (no subsystem reads `$HOME` directly anymore), so `KERVAN_HOME` alone pins the entire state root to `C:\ProgramData\kervan\home\.kervan`. `HOME` is still pinned to the parent directory as a fallback if `KERVAN_HOME` is absent, instead of `systemprofile` or `C:\tmp`.

## Verifying the Service

```powershell
# Service status
Get-Service KervanDaemon

# Discovery metadata exists in the rendezvous directory (path is KERVAN_SOCKET_DIR)
Get-Content "C:\ProgramData\kervan\sockets\kervan.json"   # LocalSystem mode
```

Then **open a new terminal** (environment variables only take effect in new shells; newly installed `LocalSystem` services pin the installing operator's SID into the pipe DACL so a regular terminal can connect directly — #906; older installs without a pinned SID require an elevated terminal) and run a round-trip check:

```powershell
# If ts-ipc is built
node C:\path\to\Kervan\ts-ipc\dist\kervan.mjs health

# Otherwise
npx tsx C:\path\to\Kervan\ts-ipc\cli.ts health
```

A successful `health` call proves the CLI connected to the service's named pipe `\\.\pipe\kervan-kervan.sock` (the pipe name is derived solely from the socket filename and works across user contexts). **Note (#906)**: by default, the pipe is created with the daemon token's default DACL (`SYSTEM` + `Administrators`), so clients in a standard (non-elevated) session get `connect EPERM` — use an elevated terminal, or install with `-RunAs CurrentUser` if regular sessions must connect directly. **Newly installed `LocalSystem` services also pin the installing operator's SID into the pipe DACL** (via service-level env var `KERVAN_PIPE_CLIENT_SID`, which the daemon turns into an ACE on bind): the operator's regular terminal can connect directly while other local accounts remain denied by the kernel. Existing installs without a pinned SID and overridden manual env vars follow the previous rule (elevated terminal / `CurrentUser`). The **rendezvous directory** layer is verified by `kervan.json` above: metadata-scanning discovery (CLI, gateways) relies on `KERVAN_SOCKET_DIR` pointing at the same directory — without it, those clients scan their own `%TEMP%\kervan-sockets\` and never see the service's metadata. Liveness probing (`process.kill(pid, 0)`) treats `EPERM` as alive; a well-formed probe can only return `ESRCH` (gone) or `EPERM` (alive but no permission to signal), and all other failures (including malformed pids rejected by Node) are treated as dead (#915). Non-elevated clients can therefore recognize the `SYSTEM` service's metadata instead of discarding it as dead and spawning a doomed engine whose pipe bind immediately fails with "Access is denied".

## Service Account and Credential Scope

|                                | `-Mode ScheduledTask` (interactive desktop default, #940)         | `-Mode MachineService -RunAs LocalSystem`                                                                                       | `-Mode MachineService -RunAs CurrentUser`                                            |
| ------------------------------ | ----------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| Admin / password               | Not required                                                      | Admin required (no password)                                                                                                    | Admin required + real account password (Windows Hello PIN fails with 1069/7038/7000) |
| State root & workspace         | `%USERPROFILE%\.kervan` (shared with CLI, operator read/write)    | `C:\ProgramData\kervan\home\.kervan` (config/secrets `SYSTEM`+`Admins` only; `workspace\` grants installing operator `RX`)      | `%USERPROFILE%\.kervan` (shared with CLI)                                            |
| Credential Manager / `gh auth` | **Available** (real interactive token)                            | **Unavailable** (tool shells run as `NT AUTHORITY\SYSTEM`; `GITHUB_TOKEN`/`GH_TOKEN` are also stripped by `SENSITIVE_ENV_KEYS`) | Fragile (service token may not load the full user credential store)                  |
| Best for                       | Personal dev machines / workflows needing `gh auth` or user creds | Headless servers / unattended boot-persistent hosts                                                                             | Boot-persistent hosts that must run under a specific account                         |

> **State root and directory permissions (#939)**: In `LocalSystem` mode, `C:\ProgramData\kervan\home` and `.kervan` use separate ACLs (blocking `Users` inheritance so plaintext secrets cannot be read). On install and upgrade, `Repair-OperatorWorkspaceAcl` automatically grants the installing operator's SID traverse permission on `home` / `.kervan` and inherited read-only (`(OI)(CI)RX`) on `home\.kervan\workspace`, printing `Home workspace: ... (operator-readable: yes/no)` in the install summary.
> If you copy `config.json` into the service directory and need to tighten its secret ACL manually, **tighten only `config.json` itself** — never run `/inheritance:r` on the entire `.kervan` directory, which would also lock out `workspace`:
>
> ```powershell
> icacls 'C:\ProgramData\kervan\home\.kervan\config.json' /inheritance:r /grant:r 'SYSTEM:F' 'Administrators:F'
> ```
>
> Service-side config is a snapshot: after changing providers or rotating keys, copy it again and run `Restart-Service KervanDaemon` (the daemon reads config only at startup).
> **Unprivileged round-trip verification (#830)**: The `ROUNDTRIP` step in `deploy\windows\verify-install.ps1` now drops privileges to Medium Mandatory Level (`S-1-16-8192`) via `runas /trustlevel:0x20000` and runs `kervan health`, really verifying standard-user access to the `LocalSystem` named pipe via `KERVAN_PIPE_CLIENT_SID`.

## Upgrading

Re-run `install.ps1` (that is the upgrade path): an existing service is replaced (automatically under `-NonInteractive`, after confirmation in interactive mode), then re-registered and started. If the exe path is unchanged (in-place rebuild or re-extract), the new binary still has to be copied over the service path first — if the daemon is running from the build output (see the note under "Obtaining the Daemon Executable" above), the lock bites earlier during in-place rebuilds: `cargo build --release`'s link step is blocked too because the running service locks the file. Follow the lock handling below (automatic stop/resume via the script, or manual stop before copying), then `Restart-Service KervanDaemon` to load the new binary.

**A running service locks its binary**: the service holds a kernel image lock on `kervan-core.exe` (binPath is usually `%USERPROFILE%\.kervan\bin\kervan-core.exe`). The repo-root `install.ps1` probes for the lock before copying — in an admin shell it stops `KervanDaemon`, copies, and restores it at the end; in a non-admin interactive shell it prompts for a self-elevated re-run (`[Y/n]`, one UAC prompt; the elevated run stops the service, copies, restarts it, and runs a `health` round-trip); `-NonInteractive` stops here and tells you to stop the service manually instead of failing mid-copy (the last step of `-InstallService` starts the service anyway). When upgrading by calling this script directly (`deploy\windows\install.ps1 -DaemonPath <exe>`), stop the service yourself first or point `-DaemonPath` at an unlocked new file.

When re-running `install.ps1` on a host installed before #831, an existing `C:\ProgramData\kervan` root (owned by `SYSTEM`/`Administrators` with inherited DACL) is **hardened in place** without affecting config, sessions, or skills; only reparse points, foreign owners, or junctions inside existing subdirectories fail closed with targeted remediation instructions (no full directory deletion required).

## Management Commands

```powershell
Start-Service KervanDaemon
Stop-Service KervanDaemon
Restart-Service KervanDaemon
Get-Service KervanDaemon
sc qc KervanDaemon    # Detailed configuration (including failure recovery policy)
```

You can also manage the service graphically via `services.msc` (search "services" in the Start menu).

## Automatic Recovery of `daemon.lock` After a Crash

Windows has no `flock`, so the daemon holds an exclusive lock on an out-of-range byte of `daemon.lock` via `LockFileEx`; the kernel releases the lock automatically when the process exits (including crashes, `Stop-Process -Force`, and service termination). The pid stored in the file is only a human-readable hint, so a stale `daemon.lock` does not block the next startup and does not need to be deleted manually. A second daemon is still rejected by the kernel lock.

If startup still reports the lock is held, check whether another daemon process is actually running:

```powershell
Get-Process kervan-core -ErrorAction SilentlyContinue
```

If one is running, stop it first; if none is running and startup is still rejected, treat that as a bug — keep `daemon.lock` and report it rather than deleting it and forcing startup.

## Uninstall

```powershell
PowerShell -ExecutionPolicy Bypass -File deploy\windows\uninstall.ps1

# Also remove data (service config + personal data)
PowerShell -ExecutionPolicy Bypass -File deploy\windows\uninstall.ps1 -Purge

# Or: install.ps1 -Uninstall [-Purge]
```

The uninstall script stops and deletes the service (falling back to `sc.exe delete` when the exe is missing), removes `KERVAN_SOCKET_DIR` from both **Machine and User scopes**, and lists (or deletes with `-Purge`) leftover data:

- `C:\ProgramData\kervan` — service data (config home, sockets; automatically hardened during install, see step 2)
- `%USERPROFILE%\.kervan` — your personal data (**never touched without `-Purge`**)
- `C:\Windows\System32\config\systemprofile\.kervan` — legacy `LocalSystem` profile data from earlier installs (if present)

## Logging

The daemon logs to `stderr` by default; in Windows Service mode (or detached `--daemon` startup), the parent/daemon redirects `stderr` to `<state root>\logs\daemon.log` (8 MiB cap, up to 3 rotated generations `.1`..`.3`):

- Use `kervan doctor` or the `health` RPC to inspect the actual log location and size (`log_sink` / `log_path` / `log_bytes`)
- Service start/stop control-plane errors are still logged in **Event Viewer → Windows Logs → Application**
- For live foreground observation, start without `--daemon`: `kervan-core.exe` (`--daemon` redirects logs to `<state root>\logs\daemon.log`)

## Troubleshooting

### Service Cannot Start

1. **Event Viewer**: Windows Logs → Application, look for `KervanDaemon` errors.
2. `sc query KervanDaemon` — `STOPPED` with non-zero `WIN32_EXIT_CODE` indicates startup failure.
3. `sc qc KervanDaemon` — confirm `binPath` is correct and includes `--run-as-service`.
4. Run directly in the foreground to diagnose: `.\kervan-core.exe --daemon`
5. `CurrentUser` mode fails with **1069** or **Event ID 7038 / 7000** (`The user name or password is incorrect`):
   - **Windows Hello PIN is not a service login password**: `CurrentUser` mode requires a real local or Microsoft account password, not a PIN.
   - If the account uses a passwordless Microsoft account / Windows Hello-only login, Windows Services cannot log in as that account — use the default `LocalSystem`.
   - You can also open `services.msc` → **Kervan AI Coding Assistant** → **Log On** tab, re-enter the real password and apply (the system automatically grants "Log on as a service"), or grant the right directly via `secpol.msc`.

### Clients Cannot Connect to the Daemon

1. Confirm the service is running: `Get-Service KervanDaemon`
2. Confirm `kervan.json` exists in the **rendezvous directory** (`LocalSystem` mode: `C:\ProgramData\kervan\sockets\`). If missing: the service's environment variable did not take effect — re-run `install.ps1` or reboot and try again (Machine-level env vars may require a reboot for services; service-level `Environment` is read on every start).
3. Confirm your terminal is **newly opened** (old shells inherit old environments).
4. Foreground debugging: first `Stop-Service KervanDaemon` (a foreground daemon competes for the same machine-global pipe), and in that shell run `Remove-Item Env:\KERVAN_SOCKET_DIR` — after a `LocalSystem` install it is a **Machine-level** variable that new shells inherit, so the foreground daemon would land in the service's rendezvous directory instead of `%TEMP%\kervan-sockets`.

### Service Stuck in `START_PENDING`

The service host process spawns the `--daemon` child process; if the child fails to start, it times out. Check Event Viewer.

## Socket Paths

| Platform | Rendezvous directory (metadata)                                                    | Transport                                      |
| -------- | ---------------------------------------------------------------------------------- | ---------------------------------------------- |
| Windows  | `KERVAN_SOCKET_DIR`, default `<TEMP>\kervan-sockets`                               | Named pipe `\\.\pipe\kervan-<socket filename>` |
| Linux    | `$XDG_RUNTIME_DIR/kervan-sockets` (fixed socket is `$XDG_RUNTIME_DIR/kervan.sock`) | UDS                                            |
| macOS    | `/tmp/kervan-sockets`                                                              | UDS                                            |

All clients (CLI, Web UI, Telegram Bot, etc.) rendezvous with the daemon on the same directory/pipe and share session state. Note: the pipe name is derived solely from the socket filename (machine-global), while the rendezvous directory determines where **discovery metadata** lives — which is the root cause of the `LocalSystem` trap.

## Compatibility with Other Clients

Kervan adopts a **single-daemon + multi-client** architecture:

```text
                    ┌──────────────┐
                    │ KervanDaemon │ (Windows Service / systemd / launchd)
                    │  (resident)  │
                    └──────┬───────┘
                           │ IPC (Unix domain socket / Named pipe)
          ┌────────────────┼────────────────┐
          │                │                │
    ┌─────┴─────┐   ┌─────┴─────┐   ┌─────┴─────┐
    │  CLI      │   │  Web UI   │   │ Telegram  │
    │ (kervan)  │   │ (browser) │   │   Bot     │
    └───────────┘   └───────────┘   └───────────┘
```

## Technical Implementation and Known Limitations

- Uses the [`windows-service`](https://crates.io/crates/windows-service) crate to interact with Windows SCM; service host process (manages SCM connection) + `--daemon` child process.
- **Stop is forced**: SCM Stop only sets the shutdown flag inside the service host process, and the host then calls `child.kill()` (`TerminateProcess`) — the child's graceful persistence path (`is_shutdown_requested`) cannot see that flag, so it relies on periodic saves as a safety net. (An older version of this doc claimed the child exits gracefully, which did not match the code and has been corrected; graceful propagation is a follow-up.)
- The service host redirects the child's `stderr` directly to `<state root>\logs\daemon.log` (`Stdio::null()` stdout), avoiding blocked un-drained pipes.
- The service root is hardened (#831): `install.ps1` sets `C:\ProgramData\kervan` owner to `Administrators` and applies a protected DACL (`SYSTEM` + `Administrators` full control, `Users` read-only `(OI)(CI)RX` to preserve user-session discovery scans, inheritance disabled) before creating subdirectories; it rejects reparse points, foreign-owned directories, and junction subdirectories, and hardens existing roots owned by `SYSTEM`/`Administrators` in place. The named pipe's own ACL is still the default (`perms.rs` is a no-op on Windows), and `<TEMP>\kervan-sockets` under `-RunAs CurrentUser` remains writable by `Users` — isolating both on multi-user machines is a follow-up.
- Conditional compilation: `#[cfg(target_os = "windows")]`, so Linux/macOS compilation is unaffected.

## Built-in Skills (#372)

`install.ps1` step 2b installs built-in skills using the **same** subcommand as Unix `install.sh` (no duplicate implementation):

```powershell
kervan-core.exe skills install --bundled --source <extract-dir>\skills
```

- **Source**: prefers `skills\` at the root of the release zip (packaged by `scripts/package-windows.ps1`, alongside `kervan-core.exe`); falls back to `.kervan\skills` when running from a repository checkout.
- **Target**: `$env:KERVAN_HOME\skills` (default `$HOME\.kervan\skills`). In `LocalSystem` mode it **also** writes to the service-level root `C:\ProgramData\kervan\home\.kervan\skills`, because the daemon process reads the service-level `KERVAN_HOME` (otherwise the service would see no skills).
- **Marker file**: `<skills>\.kervan-bundled.json` (`{ version, skills: { <name>: { kind, sha256 } } }`). This reports these entries as `source: builtin` in `kervan-core skills status` and protects your edits: skills whose content differs from the marker are **skipped** and backed up to `skills\.bundled-backup\<timestamp>\<name>`, and never silently overwritten.
- **`--force-bundled`** (equivalent to `--force`): ignores the marker and edits, backing up first: `kervan-core.exe skills install --bundled --source <extract-dir>\skills --force-bundled`
- **Degraded behavior**: if the skills directory is not found or the subcommand fails, the script warns with `[!]` explaining that built-in skills were not installed (no marker / no provenance) and continues installing the service (service registration is not aborted). The `Skills:` line in the summary shows the actual root written.

### KERVAN_HOME Layout (with Skills)

```text
%USERPROFILE%\.kervan\            # User side (shared with service in CurrentUser mode)
  skills\                          # Built-in skills + your own skills
    .kervan-bundled.json           # Installer marker (provenance)
    .bundled-backup\<ts>\          # Backup copies of edited skills
    team-orchestration\SKILL.md
  config.json

C:\ProgramData\kervan\home\.kervan\   # Service-level root in LocalSystem mode (also contains skills\)
```

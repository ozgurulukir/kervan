# Kervan Usage Guide

[Home](../../README.md) > [usage](./README.md) > **Kervan Usage Guide**

## Contents

- [1. Installation](#1-installation)
- [Linux / macOS](#linux--macos)
- [Windows (native)](#windows-native)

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

Full details and troubleshooting: [`deploy/windows/README.md`](../../deploy/windows/README.md).

> WSL2 alternative: the Unix daemon also runs inside WSL2 (`./install.sh`) if
> you prefer not to use a Windows service.

---

Previous: [Home](../../README.md) | [Index](./README.md) | Next: [Configuring Models](models.md)

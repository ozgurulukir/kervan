# Windows Asset, Dry Run & Panic Policy

[Home](../../README.md) > [operations](./README.md) > **Windows Asset, Dry Run & Panic Policy**

## Contents

- [Supported Platforms and Recovery](#supported-platforms-and-recovery)
- [Windows Release Asset](#windows-release-asset)
- [Dry Run](#dry-run)
- [Panic Policy](#panic-policy)
- [See also](#see-also)

## Supported Platforms and Recovery

- Linux and macOS are supported for the Rust daemon and Unix-socket IPC.
- Windows is supported natively: named-pipe IPC plus the `KervanDaemon`
  service (`deploy/windows/install.ps1`); WSL2 also works. See
  [`USAGE.md`](../usage/README.md) and [`deploy/windows/README.md`](../../deploy/windows/README.md).
- Before upgrading, preserve `~/.kervan/config.json`, `cron.json`, session
  files, and the current commit hash. The daemon migrates compatible state on
  startup; malformed files are reported and are not overwritten automatically.
- To roll back, stop the daemon, restore the previous binary and configuration
  backup, then restart. Keep the newer state backup until the old version has
  resumed successfully.
- For support diagnostics, collect `kervan --version`, daemon status output,
  the platform-context artifact, and redacted logs. Do not attach prompts,
  credentials, session files, or raw provider responses.

## Windows Release Asset

The Windows zip is CI-guarded: a `v*` tag run packages it in the tag-only
`release-windows` job described above, so no manual upload is part of the normal
release flow. The commands below are for local rehearsal on a Windows host, or
for repairing a failed tag leg; CI remains the authority:

```powershell
# Prerequisites: cargo build --release --locked -p kervan-core -p kervan-web
# (repo root) + npm run build:cli + npm run build:ui (root)
PowerShell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
# → dist/kervan-<ver>-x86_64-windows.zip (kervan-core.exe, kervan-team.exe,
#   kervan-web.exe, kervan.mjs, INSTALL.txt, skills\, web\ui\)

gh release upload v<ver> dist/kervan-<ver>-x86_64-windows.zip
```

## Dry Run

To rehearse the flow, use a temporary branch and a scratch version:

```bash
git switch -c release-dry-run
# Edit kervan-core/Cargo.toml [package] version to the scratch value, then:
scripts/release-sync-version.sh
git diff -- kervan-core/Cargo.toml kervan-web/Cargo.toml Cargo.lock package.json ts-ipc/package.json gateways package-lock.json
git switch -
git branch -D release-dry-run
```

## Panic Policy

The root `Cargo.toml` workspace sets `panic = "abort"` for every member's
release profile, so **any**
panic terminates the process immediately — including a panic inside a spawned
background task. That is a deliberate trade: a daemon whose exporter, watchdog or
session writer has silently died is worse than a daemon that stops and is
restarted.

Two consequences for anyone touching the daemon:

- **Never block a runtime thread.** `RwLock::blocking_read` / `blocking_write`
  and friends panic when called from inside a runtime, and that panic is a
  process abort in the shipped binary (#843). Use the async form, or move the
  blocking work into `tokio::task::spawn_blocking`.
- **The test suite does not see this class by default.** Tests run under the dev
  profile where panics unwind, and tokio catches a panicking task inside its
  harness; a dropped `JoinHandle` therefore turns "the worker dies" into "the
  test passes". Anything whose death is fatal in release has to be provable in
  dev (#848), and changes to background workers deserve a `cargo build --release`
  run before merge.

## See also

- [Operations runbook](README.md)

Previous: [Release Artifacts & Binary Install](release-artifacts.md) | [Index](./README.md) | Next: [Event-Driven Wake-Ups](event-wakeups.md)

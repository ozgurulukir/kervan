# Release Guide

## Version Policy

Kervan uses one monorepo version, and **`kervan-core/Cargo.toml` is the
single source of truth**. Every Node workspace manifest (root `package.json`,
`ts-ipc`, `gateways/*`) and the `kervan-web` Cargo manifest are stamped from it
by `scripts/release-sync-version.sh`; the root `package-lock.json` is the only
Node lockfile (single npm workspace root), refreshed by the same script. The
Rust crates share one root `Cargo.lock` and release profile via the root
`Cargo.toml` workspace (#1229).
Breaking changes are called out in the `CHANGELOG.md` entry rather than
encoded in the version number alone.

**Calendar versioning (CalVer)**: versions follow `YYYY.MM.MICRO` (e.g.
`2026.11.0`) — a valid Cargo/npm semver triple where major = year, minor =
month, patch = micro increment within the month. MICRO is the within-month
release counter: it increments in sorted order, the month rolls over when
the calendar month changes, and MICRO resets to 0. Next example after
`2026.11.0`: `2026.11.1` (the second November release).

**Build suffix**: the Rust binaries (`kervan-core`, `kervan-team`) enrich
`--version` with a compile-time `git describe --always --tags --dirty
--broken` suffix baked in by `kervan-core/build.rs`:

- clean tagged build → `kervan-core 2026.11.0`
- commits past the last tag → `kervan-core 2026.11.0+3.g1a2b3c4`
- modified worktree → `kervan-core 2026.11.0+3.g1a2b3c4-dirty` (or
  `2026.11.0-dirty` exactly at a tag)

The suffix is display-only (`brand::display_version()`); Cargo metadata is
never modified, and git-less tarball builds simply print the bare version.
The suffix refreshes only when files under the crate change, so a rebuild
right after `git commit`/`git tag` alone can still report the previous
suffix (e.g. a stale `-dirty`) until any source file changes.
The `kervan` CLI prints its manifest version from `ts-ipc/package.json`.

## Release Flow

1. Set the new version in `kervan-core/Cargo.toml` (`[package] version`).
2. Run `scripts/release-sync-version.sh` to stamp `kervan-web/Cargo.toml`, the
   root `Cargo.lock`, the root and workspace `package.json` manifests, and
   refresh `package-lock.json`. A stale `Cargo.lock` breaks every `--locked`
   gate, so it must be committed with the manifests.
3. Update the matching `CHANGELOG.md` section and the literal version pins
   in the docs (`README.md` title, `docs/USAGE.md`,
   `docs/OPERATIONS_RUNBOOK.md`, the bug-report template placeholder).
4. Run `npm run verify-all` (includes format check, shellcheck, the tooling self-tests, the version-sync check, lint, typecheck, `build:ui` (Vite + CSP check), `cargo check --locked`, `npm test`, and `cargo test --locked`).
5. Commit the version and changelog changes.
6. Create an annotated tag: `git tag -a v<version> -m "Kervan v<version>"`.
7. Push the commit and tag together: `git push origin HEAD v<version>`.

Do not create a tag before the release commit is reviewed. Existing release
tags are immutable; publish a new dated version when a release needs correction.

**Release commits carrying `[skip ci]`**: the CI jobs that validate a
release — the tag version-parity gate and the release build — fire only on
`v*` tag pushes, and a `[skip ci]` commit suppresses them. When the release
commit carries `[skip ci]`, run the equivalents locally after tagging:
confirm `git describe --tags --exact-match HEAD` prints the release tag,
confirm that tag equals `v` + the `kervan-core/Cargo.toml` version, and run
`cargo build --release --locked -p kervan-core -p kervan-web` from the repo root
for the artifacts.

## Tag release artifacts

Pushing a `v*` tag runs the `release-build` job in `.github/workflows/ci.yml`.
It builds all three Rust binaries with `--locked`, fails if any is missing, and
creates (or updates) the GitHub Release for that tag with these assets:

- `kervan-core` — the daemon
- `kervan-team` — the multi-agent team CLI
- `kervan-web` — the browser web gateway (Rust runtime since the #1235 cutover)
- `SHA256SUMS` — SHA-256 checksums for the release binaries (`sha256sum -c SHA256SUMS`)
- `release-metadata.txt` — version, commit, platform and toolchain versions

The job declares `contents: write` scoped to itself; every other job keeps the
global `contents: read`. The three binaries are one release unit — `install.sh`
copies all three and the Windows package contains all three — so the job fails
rather than publish a daemon without its team CLI (#574) or a web gateway
without the Rust `kervan-web` binary (#1255). The offline test
`scripts/release-artifacts.test.mjs` asserts the workflow's artifact list still
names all three binaries.

**Installed name**: the Rust gateway keeps the name `kervan-web` — there is no
`kervan-web-rs` alias. The cutover point was #1235: the TS server and its
`~/.local/bin/kervan-web` tsx launcher were retired, and `install.sh` replaces
that path with a symlink to the installed Rust binary (the Windows installer
removes a stale `kervan-web.cmd` the same way), so the two surfaces cannot both
claim the command. Release assets therefore ship the binary under its final
installed name.

The tag-only `release-windows` job runs after `release-build` succeeds on
`windows-latest`. It builds native `.exe` binaries with `--locked`, bundles the
CLI, packages them with `scripts/package-windows.ps1`, checks the zip contains
all three binaries plus `kervan.mjs`, `INSTALL.txt` and `skills/`, publishes
`SHA256SUMS-windows` for the zip (`Get-FileHash`), uploads the zip as a workflow
artifact and attaches both files to the same GitHub Release with
`gh release upload --clobber`. Its `contents: write` permission is scoped to the
job. The offline release-artifacts guard fails if that packager, verification
or upload wiring is removed; it never needs a tag, token or Windows host.

## Supported Platforms and Recovery

- Linux and macOS are supported for the Rust daemon and Unix-socket IPC.
- Windows is supported natively: named-pipe IPC plus the `KervanDaemon`
  service (`deploy/windows/install.ps1`); WSL2 also works. See
  [`USAGE.md`](USAGE.md) and [`deploy/windows/README.md`](../deploy/windows/README.md).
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
# Prerequisites: cargo build --release --locked -p kervan-core -p kervan-web (repo root) + npm run build:cli (root)
PowerShell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
# → dist/kervan-<ver>-x86_64-windows.zip (kervan-core.exe, kervan-team.exe,
#   kervan-web.exe, kervan.mjs, INSTALL.txt)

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

- [Operations runbook](OPERATIONS_RUNBOOK.md)

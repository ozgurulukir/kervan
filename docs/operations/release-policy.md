# Release Guide

[Home](../../README.md) > [operations](./README.md) > **Release Guide**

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
4. Run `npm run verify-all` (via `scripts/verify-all.mjs`: format check, shellcheck, the tooling self-tests, the ratchets, the version-sync check, lint, typecheck, `build:ui` (Vite + CSP check), `cargo check --locked`, `npm test`, and `cargo test --locked` — static gates in a bounded parallel pool on POSIX, then the two test suites sequentially; the original sequential chain on Windows, #1359).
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

Previous: [Enabling the Trust Gate & Dependabot](trust-gate-and-dependabot.md) | [Index](./README.md) | Next: [Release Artifacts & Binary Install](release-artifacts.md)

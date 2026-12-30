# Contributing to Kervan

Thanks for your interest in Kervan! This document covers how to build, test,
and submit changes. For architecture and deeper development conventions, see
[`AGENTS.md`](AGENTS.md) and [`docs/internals/README.md`](docs/internals/README.md).

## Repository Layout

Kervan is a monorepo: the Rust daemon and binaries live in `kervan-core/`, the
shared TypeScript IPC library + CLI live in `ts-ipc/`, and the chat
surfaces live in `gateways/` (Telegram, Feishu, WhatsApp, Web). All TypeScript
packages share one npm workspace root (single root lockfile).

## Prerequisites

- **Rust** via [rustup](https://rustup.rs). The repo pins the exact compiler in
  [`rust-toolchain.toml`](rust-toolchain.toml), so rustup installs it on the
  first `cargo` invocation; "green locally" then means "green in CI". The
  `rust-version` MSRV floor in [`kervan-core/Cargo.toml`](kervan-core/Cargo.toml)
  stays 1.97.
- **Node.js** — the exact development, CI and sandbox-image pin lives in
  [`.nvmrc`](.nvmrc) (`24.20.0`; use `nvm use` or another version manager that
  reads that file). CI's `actions/setup-node` steps use
  `node-version-file: .nvmrc`. The root `package.json` `engines.node`
  (`>=22.19.0`) is a compatibility floor for end users, not a second pin.
- **npm** ≥ 11
- **ShellCheck** (`shellcheck`) — the `*.sh` gate, locally in `verify-all` and
  the pre-commit hook, and in CI
- **cargo-nextest** (_optional_) — with `cargo-nextest` on `PATH` (or in
  `~/.cargo/bin`) the pre-push Rust suite runs under `cargo nextest run`, which
  runs the workspace's test binaries in parallel; without it the hook falls back
  to serial `cargo test --workspace --locked`. `cargo install cargo-nextest
--locked`.
- **jq** — required by `scripts/release-sync-version.sh` (the version-sync
  gate in `verify-all` and CI); not shipped by stock macOS
- Linux, macOS, or Windows (native; WSL2 also works)

## Building

The canonical install (builds the Rust core, installs workspace dependencies,
pre-bundles the CLI, creates launchers in `~/.local/bin/`):

```bash
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
./install.sh
```

For development without the installer:

```bash
make install                                     # cargo fetch --locked + npm install
cargo build --release --locked -p kervan-core
npm run build:cli                                # bundle the TS CLI
```

Cargo invocations in CI, `make`, `npm run lint/check` and the commit hook use
`--locked`, so gates build from the committed `Cargo.lock` rather than silently
resolving a new dependency graph.

## Running Tests

```bash
# Rust test suite for kervan-core + kervan-web (CI uses --test-threads=2)
cargo test --workspace --locked
make test-fast                                   # unit tests only

# TypeScript test suites across all workspaces
npm test

# Typecheck all workspaces
npm run typecheck
```

### Workspace links (`node_modules/kervan-ipc`)

The `ts-ipc` package is published as `kervan-ipc`, so npm workspaces link
`node_modules/kervan-ipc -> ../ts-ipc`. If that link goes dangling (for example
it still points at a scratch path from an old worktree install), the root
`npm run typecheck`, the husky `lint-staged` hook, and parts of the
`gateways/web` suite fail with `Cannot find module 'kervan-ipc'`. Check and
repair it with:

```bash
scripts/check-workspace-links.sh          # report dangling node_modules symlinks
scripts/check-workspace-links.sh --fix    # repoint node_modules/kervan-ipc -> ../ts-ipc
```

The checker uses portable `find -type l -print` plus the shell's own
`[ -L ] && [ ! -e ]` predicate (the same test as its repair path), so it works
with BSD/macOS `find` as well as GNU; a `find` failure is reported instead of
being swallowed into an empty result.

## Quality Gates

```bash
npm run verify-all   # format + shellcheck + self-tests + ratchets + version-sync + lint + typecheck + tests
cargo fmt --all
```

`npm run verify-all` delegates to `scripts/verify-all.mjs`: on POSIX the static
gates run in a bounded parallel pool, then `npm test` and
`cargo test --workspace --locked` run alone and in that order (the Rust suite
has timing-bearing tests, so no test suite ever shares the cores with static
gates or with each other). On Windows native it runs the original sequential
chain, because `npm`/`npx` are `.cmd` shims there; `scripts/verify-all.test.mjs`
covers both paths offline (#1359).

The `*.sh` gates — the installer and version-sync self-tests,
`release-sync-version.sh --check` — run under bash, and `check-shell.mjs` needs
the `shellcheck` linter as well. On Windows native that usually means Git Bash
or WSL: without a prerequisite each gate reports a skip with the reason instead
of failing, and CI passes `--require` to both runners plus
`KERVAN_REQUIRE_POSIX_SHELL=1` for the self-tests, so it can never skip them
(#826). `scripts/posix-shell.mjs` owns the bash probe. The precedence is
deliberate: `lint-staged` runs `shellcheck` directly on staged `*.sh`, so a
missing linter fails the commit; `verify-all` calls `check-shell.mjs` without
`--require` and reports skip-with-reason; CI calls it with `--require`, so the
same absence fails the build. `scripts/run-sh.mjs` applies the same split for
bash.

A pre-commit hook (`husky` + `lint-staged`) runs Prettier, ESLint, `tsc`,
`cargo clippy`, `rustfmt`, and `shellcheck` on staged files automatically.
A staged `ts`/`tsx` file typechecks the workspace it belongs to, and the whole
tree only when it matches no listed workspace, sits outside the repo, or is a
`ts-ipc` file (every gateway typechecks against `kervan-ipc`). `cargo check` is
not repeated there: `cargo clippy` type-checks the crate with the same flags,
and the duplicate pass cost 29 s warm (#1356); it stays in `npm run check`,
`verify-all` and CI. `npm run verify-all` is the superset gate:
it also runs the `scripts/*.test.mjs` tooling self-tests, the file/function-length
ratchets, the version-sync check, and shellcheck over _every_ tracked script, not
only the staged ones.

The pre-push hook (`.husky/pre-push`) is the third gate, and it runs only what the
push touches: the file-length ratchet always, the tooling self-tests when the push
touches a file those suites assert on (`scripts/`, `.husky/`, `.github/`, `deploy/`,
`ui/src/`, the WhatsApp crypto-patch helper, any `*.rs`/`*.sh`/`*.ps1`, the
manifests, `Makefile`, `rust-toolchain.toml`, `.nvmrc`, `CONTRIBUTING.md`,
`lint-staged.config.js` — four of those suites are whole-tree scanners, so only a
docs-shaped push is free),
the `kervan-ipc` suite for TS/JS, and the Rust suite for Rust (`cargo nextest run`
when `cargo-nextest` is installed, else `cargo test`).

A green `npm run verify-all` records a receipt for the tree it verified
(`.kervan/verify-receipt`, gitignored, written by `scripts/verify-receipt.mjs`).
When that receipt is fresh and names the tree of the commit being pushed, the
pre-push hook keeps the file-length ratchet and skips the rest — those suites
already ran on exactly these bytes. A receipt for a different tree, an expired
one, or no receipt at all leaves the full gate as it was, so the receipt can only
remove a duplicate run, never a gate (#1553).

What CI checks on every push/PR (`cargo check` + fmt + clippy, the Rust test
suite, a Linux/macOS/Windows platform smoke, and TypeScript typecheck + ESLint +
tests plus a gitleaks secret scan) is defined in
[`.github/workflows/ci.yml`](.github/workflows/ci.yml). Please make sure the
relevant gates pass locally before pushing.

## Submitting Changes

1. **Search first.** Check existing issues and pull requests before opening a
   new one — your bug or idea may already be tracked.
2. **Use conventional commit messages** (`feat:`, `fix:`, `docs:`, `chore:`,
   optionally with a scope, e.g. `fix(mesh): ...`). Repo history follows this
   style.
3. **Keep tests green.** Add or adjust tests for behavior changes; suites
   should pass locally (`cargo test`, `npm test`, `npm run typecheck`).
4. **Docs parity.** Behavior changes ship their documentation updates in the
   same change. The English doc set under `docs/` is authoritative.
5. **Keep PRs scoped.** One logical change per pull request, with a short
   description of what and why.

## Development Conventions

[`AGENTS.md`](AGENTS.md) is the canonical contributor guide. Highlights:

- Tests are hermetic: injected tempdir seams only, never the real
  `~/.kervan`; regression tests accompany bug fixes.
- Wire-or-remove: apply the five ordered arms in `AGENTS.md` §4 and
  [`docs/policies/wire-or-remove.md`](docs/policies/wire-or-remove.md), first match wins; wire
  is the fallback only when arms 1–4 do not apply. A "reserved" note only
  counts when it predates the PR, the item is compiler-reachable, and
  removing it would break configuration a user already persists.
- Never commit real credentials — config lives in `~/.kervan/config.json`
  and examples must use placeholders.
- Attribution discipline: describe mechanisms, keep third-party project
  credits in [`ATTRIBUTION.md`](ATTRIBUTION.md) only.
- File-length ratchet: production source files stay at or under 300 lines, and
  the checked-in allowlist may only shrink. Growing a file needs an explicit
  `--override` with a reason, and the allowlist total is capped by a global
  budget — see [`docs/policies/file-length.md`](docs/policies/file-length.md) for the three
  commands and what to do when a file genuinely has to get bigger.

## Reporting Vulnerabilities

Please don't open public issues for security reports — see
[`SECURITY.md`](SECURITY.md) for the private reporting channels.

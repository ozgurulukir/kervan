# Onboarding Report: Threshold Improvement Chronicle ⚒️📜

## Recommendation
**Strong** — Update root `README.md` and `Makefile` to fix monorepo workspace entry points, document the workspace map, align manual setup steps with actual tool behavior, and resolve broken `Makefile` socket detection.

Grounded evidence:
1. `Makefile` targets `make tui` and `make cli` look for socket files using `find /tmp -name "baoclaw*.sock"`. However, modern BaoClaw daemon sockets reside at `$XDG_RUNTIME_DIR/baoclaw.sock` (e.g., `/run/user/1000/baoclaw.sock`) or `/tmp/baoclaw-sockets/baoclaw.sock`. Running `make run` followed by `make cli` or `make tui` fails with `ERROR: No daemon socket found.` even when the daemon is running cleanly.
2. The manual setup instructions in `README.md` command step 4 specify `npx tsx ts-ipc/cli.ts`. Executing this without `esbuild` pre-compilation or workspace prefixing gives confusing behavior depending on CWD, whereas `npm run build:cli` followed by running `baoclaw` or `npx tsx ts-ipc/cli.ts` from root requires clear guidance on environment variables and CWD.
3. The root `README.md` lacks a concise monorepo workspace map that orientates a newcomer on where Rust engine components, TS IPC CLI/TUI, and surface gateways (`gateways/*`) live and how to test/verify each workspace independently.

## Files
- `README.md` — Root project documentation and onboarding entry point.
- `Makefile` — Convenience developer interface for building, testing, and running daemon/CLI/TUI.
- `ONBOARDING-REPORT.md` — Local chronicle (kept uncommitted).

## Problem
A newcomer cloning the repository attempting the canonical local dev commands faces immediate dead ends:
1. **Broken Makefile Socket Path Discovery**:
   When running `make run` in one terminal and `make cli` or `make tui` in another:
   ```bash
   $ make cli
   ERROR: No daemon socket found. Start daemon first: make run
   ```
   Because `Makefile` executes `find /tmp -name "baoclaw*.sock"`, but Linux systems put the socket at `/run/user/1000/baoclaw.sock` (or `/tmp/baoclaw-sockets/baoclaw.sock` on macOS).
2. **Missing Monorepo Map & Out-of-Sync Setup Steps**:
   A newcomer reading `README.md` does not see an explicit workspace directory breakdown (Rust `baoclaw-core`, TS `ts-ipc`, surface gateways `gateways/telegram`, `feishu`, `web`, `whatsapp`). Furthermore, the relationship between `./install.sh`, `npm run verify-all`, and individual workspace test runners is absent.

## Solution
1. Fix `Makefile` socket resolution logic in `tui` and `cli` targets to check `$XDG_RUNTIME_DIR/baoclaw.sock`, `/tmp/baoclaw-sockets/*.sock`, and `/tmp/baoclaw*.sock`.
2. Expand root `README.md` with:
   - A clear **Monorepo Structure & Workspace Map** section explaining what each directory contains and its verification commands.
   - Clarified **Getting Started / Onboarding Walkthrough** from zero to running tests across both Rust and TypeScript workspaces.
   - Updated **Manual Setup** instructions matching the actual CLI pre-bundle build step (`npm run build:cli`).

## Benefits & Risks
- **Benefits**: Eliminates setup friction for first-time contributors; ensures `make run` + `make cli`/`make tui` works out of the box; provides immediate orientation across the monorepo.
- **Risks**: Docs or Makefile drifting from underlying ts-ipc socket logic. Contained by making the socket search logic match `ts-ipc/daemon.ts` resolution.

## Verification Plan
1. Test `Makefile` socket detection: run `make run` in background, then run `make cli --help` / `make health` / `make check-all` to confirm successful connection/execution.
2. Verify all quality checks pass via `npm run verify-all` and `cargo test --manifest-path baoclaw-core/Cargo.toml`.
3. Walk the newcomer path from clean setup mental model to green build.

## Implementation Plan
1. Edit `Makefile`: update socket discovery in `tui` and `cli` targets to check `$XDG_RUNTIME_DIR`, `/tmp/baoclaw-sockets/`, and `/tmp/`.
2. Edit `README.md`: add Monorepo Workspace Map, update Manual Setup steps, and detail developer testing workflows.
3. Run verification checks (`npm run verify-all`, `cargo test`, `make check-all`).
4. Perform pre-commit checks and submit changes directly on current branch.

## Diagram
```
Before:
Clone repo ──> README ──> `make run` ──> `make cli` ──> ❌ ERROR: No daemon socket found in /tmp
                                                      ❌ Confused by monorepo layout

After:
Clone repo ──> README (Workspace Map) ──> `make install` ──> `npm run verify-all`
                                      └──> `make run` ──> `make cli` ──> 🟢 Connected to daemon socket ($XDG_RUNTIME_DIR / /tmp/baoclaw-sockets)
```

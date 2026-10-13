# Plan 07D: bao-team Hybrid Cockpit, Gateway SDK & Documentation

> **Target:** `baoclaw-core/src/bin/bao-team.rs`, `ts-ipc/gateway/commandBridge.ts`, `ts-ipc/cli/commands/team.ts`, `docs/TEAMS.md`  
> **Status:** Completed  
> **Prerequisites:** Plan 07C (Streaming IPC & Checkpoints) (Completed)

---

## 1. Objective

Complete the user-facing surfaces:

1. Turn `src/bin/bao-team.rs` into a dual-mode Developer Workbench (offline validation/DOT export) and Live Cockpit (attaches to daemon socket, renders live TUI, handles human-in-the-loop gates).
2. Wire `/team` slash commands into `ts-ipc/gateway/commandBridge.ts` so Telegram, Feishu, Web, and WhatsApp can run teams.
3. Modularize CLI commands into `ts-ipc/cli/commands/team.ts`.
4. Produce canonical documentation in `docs/TEAMS.md`.

---

## 2. Deliverables & Changes

### 2.1 `bao-team` Cockpit Upgrade (`baoclaw-core/src/bin/bao-team.rs`)

- **Socket Client:** Connect to `$XDG_RUNTIME_DIR/baoclaw.sock` via `tokio::net::UnixStream`.
- **Live Stream Renderer:**
  - Dynamic spinner & status bar for active waves.
  - Per-agent status indicators (`⏳ Running`, `✅ Done`, `❌ Failed`).
- **Interactive Checkpoint Gate:**
  When `team/wave_paused` event arrives:
  ```text
  ⏸️  Wave 0 completed. Paused for review.
  [C] Continue | [I] Inspect agent outputs | [S] Inject SharedState | [A] Abort
  Choice >
  ```
- **Attach Mode:** `bao-team attach <team-id>` attaches to any ongoing team in the daemon.
- **Offline Mode:** If daemon is down, gracefully fallback to offline `validate`, `dot`, and `match`.

### 2.2 Gateway SDK Slash Commands (`ts-ipc/gateway/commandBridge.ts`)

- Register `/team` in `CANONICAL_COMMAND_REGISTRY`:
  - `/team list`: Table of recent teams.
  - `/team run <template>`: Spawns pre-configured workflow.
  - `/team status <id>`: Renders wave card.
  - `/team abort <id>`: Stops execution.
- Implement `formatTeamCard` for chat surfaces (HTML, Markdown, Feishu Card).

### 2.3 CLI Command Modularization (`ts-ipc/cli/commands/team.ts`)

- Extract `cmd_team` out of `ts-ipc/cli.ts` into a clean, typed command module.

### 2.4 Canonical Documentation (`docs/TEAMS.md`)

- User guide with architecture diagrams, CLI commands, gateway examples, and archetype templates.

---

## 3. Hermetic Tests

1. `npm run test` (verifies gateway command bridge tests and formatters).
2. `npm run typecheck` (verifies strict TS types across all gateways and CLI).
3. `cargo test --bin bao-team` (verifies CLI parser, socket protocol handling, and fallback logic).

---

## 4. Verification Gate

```bash
cargo check
cargo test --bin bao-team
npm run typecheck
npm run test
```

---

## 5. Implementation & Verification Log

- **bao-team Live Cockpit:** Upgraded `baoclaw-core/src/bin/bao-team.rs` with dual-mode offline workbench (validate, dot, match) and live socket client/stream renderer with dynamic spinners, per-agent indicators, attach mode, and non-blocking checkpoint gate prompt (`tokio::task::spawn_blocking`).
- **Daemon Router & Server Support:** Added `send_request` helper to `IpcConnection`/`IpcWriter` and updated `TeamSpawnAndRun` to support optional pre-configured `team` payload for running DAG files directly.
- **Gateway Slash Commands:** Registered `/team` in `CANONICAL_COMMAND_REGISTRY`, implemented `handleTeam` (`list`, `run`, `status`, `abort`) and formatters (`formatTeamList`, `formatTeamCard`, `formatTeamRunResult`) in `ts-ipc/gateway/commandBridge.ts`.
- **CLI Commands:** Added modular command `ts-ipc/cli/commands/team.ts` and registered in `ts-ipc/cli/commands/index.ts`.
- **Documentation & Cross-linking:** Authored canonical user guide in `docs/TEAMS.md`, indexed in `docs/README.md`, cross-linked in `README.md`, `docs/FEATURES.md`, `docs/INTERNALS.md`, and registered `/team` in gateway help automation category.
- **Installation & Distribution (`install.sh`):**
  - Installs `bao-team` binary to `$INSTALL_DIR/bin/` and symlinks to `$BIN_DIR/bao-team` (`~/.local/bin/bao-team`).
  - Installs built-in skills from `.baoclaw/skills/` to `$INSTALL_DIR/skills/` (`~/.baoclaw/skills/`).
  - Installs DAG fixtures/templates from `baoclaw-core/tests/fixtures/` to `$INSTALL_DIR/fixtures/` (`~/.baoclaw/fixtures/`).
  - Copies complete documentation suite (`docs/*.md`) to `$INSTALL_DIR/docs/`.
  - Added auto-discovery of fixtures and templates in `bao-team` and `scm_team_spawn_and_run` across CWD, `~/.baoclaw/fixtures/`, and `~/.baoclaw/templates/`.
  - Added immediate error return when DAG files are unresolvable and support for sequence mode agent spawning.
- **Diff Review Findings & Fixes:**
  - Non-blocking stdin read for interactive checkpoints via `tokio::task::spawn_blocking` to prevent worker thread starvation.
  - Safe error handling with try-catch in `handleTeam` gateway bridge for daemon RPC calls.
  - Added CLI test assertions in `ts-ipc/cli_registry.test.ts` for `/team` and `/teams`.
  - Added cross-platform `USERPROFILE` fallback for directory discovery.
- **Quality Gates:**
  - `cargo fmt --check`: Passed
  - `cargo clippy --all-targets --all-features -- -D warnings`: 0 warnings
  - `cargo test --bin bao-team`: 13/13 tests passed
  - `cargo test --bin baoclaw-core`: 9/9 tests passed
  - `npm run typecheck`: Passed (all workspaces)
  - `npm test`: Passed (all workspaces)

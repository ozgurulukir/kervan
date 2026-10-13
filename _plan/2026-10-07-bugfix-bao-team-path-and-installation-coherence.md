# Bugfix Plan: bao-team Binary, Fixtures Resolution & Installation Coherence

> **Scope**: Eliminate hardcoded repository paths and execution mismatches across `bao-team`, catalog prompt layers, team SCM execution, agent skills (`team-orchestration`), and installation shell launchers. Ensures `baoclaw-core` and `bao-team` operate hermetically in any working directory without searching for the development repository.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Classification**: Tactical Bugfix (Unnumbered)  
> **Blocks**: Multi-Project Fleet Operations, Headless Team Execution

---

## 1. Executive Summary

During testing of multi-agent team workflows outside the BaoClaw development repository, sub-agents and terminal users encounter failures where `baoclaw-core` or `bao-team` attempts to locate the development repository (`BaoClaw-personal` or `baoclaw-core`) rather than relying on installed binaries and global configurations.

An in-depth root-cause investigation identified 6 interrelated defects across 3 distinct layers (Agent Skills, Core Rust Path Resolution, and Shell/Installation Scripts):

### Defect Matrix

| Defect ID | Layer          | Location                                                                             | Manifestation / Symptom                                                                      | Root Cause                                                                                                                                           |
| :-------- | :------------- | :----------------------------------------------------------------------------------- | :------------------------------------------------------------------------------------------- | :--------------------------------------------------------------------------------------------------------------------------------------------------- |
| **D1**    | **Skill**      | `.baoclaw/skills/team-orchestration/SKILL.md` (and `~/.baoclaw/skills/...`)          | Agent tries to find repository root and `Cargo.toml`                                         | Skill instructs agents to run `cargo run --bin bao-team -- ...` instead of the global `bao-team` binary.                                             |
| **D2**    | **Skill**      | `.baoclaw/skills/team-orchestration/SKILL.md:92,114`                                 | Stale references and broken absolute project paths                                           | Refers to legacy `code-tandem` project name and hardcodes `/home/aristo/Projects/renAI`.                                                             |
| **D3**    | **Binary**     | `baoclaw-core/src/bin/bao-team.rs:58-70` (`load_registry`)                           | `❌ Cannot find dag_registry.json (searched tests/fixtures/)`                                | `load_registry()` only searches relative repo paths (`tests/fixtures/`, `baoclaw-core/tests/fixtures/`), completely ignoring `~/.baoclaw/fixtures/`. |
| **D4**    | **Engine**     | `baoclaw-core/src/engine/catalog/layers/prompts.rs:57` & `shared_client/team.rs:493` | Catalog sync / DAG dispatch inspects `baoclaw-core/tests/fixtures` inside foreign workspaces | Candidate lists hardcode repository relative paths before checking `$BAOCLAW_HOME` or `~/.baoclaw/fixtures/`.                                        |
| **D5**    | **Installer**  | `install.sh:175-210` (`make_launcher` & CLI launcher)                                | Child processes and sub-agents cannot resolve `BAOCLAW_HOME` or find `bao-team`              | Launchers set `BAOCLAW_HOME` without `export`, do not export `BAOCLAW_TEAM_BIN`, and do not prepend `$BAOCLAW_HOME/bin` to `PATH`.                   |
| **D6**    | **Docs/Build** | `AGENTS.md:18` & `Makefile`                                                          | Missing `bao-team` binary deployment                                                         | Deployment instructions only specify `cp target/release/baoclaw-core ~/.baoclaw/bin/`, omitting `bao-team`.                                          |

---

## 2. Goals and Non-goals

### Goals

1. **Hermetic Execution Outside Repository**: Ensure `bao-team match`, `bao-team repl`, `bao-team validate`, and `bao-team run` execute successfully from any working directory (`/tmp`, user project workspaces) without requiring repository presence.
2. **Global Fixture Resolution**: Prioritize `$BAOCLAW_HOME/fixtures/` and `~/.baoclaw/fixtures/` over development repository relative paths.
3. **Agent Skill Alignment**: Update `team-orchestration/SKILL.md` to instruct agents to use `bao-team` directly, eliminating `cargo run --bin bao-team` invocations and cleaning up stale project references.
4. **Environment & PATH Coherence**: Update `install.sh` launchers to export `BAOCLAW_HOME`, `BAOCLAW_TEAM_BIN`, and ensure `$BAOCLAW_HOME/bin` is in `$PATH` for all sub-processes.
5. **Deployment Parity**: Align `AGENTS.md` and `Makefile` so `bao-team` is always built and deployed alongside `baoclaw-core`.

### Non-goals

- Redesigning DAG scheduling semantics (`DagScheduler`) or catalog event sourcing.
- Modifying IPC wire protocol or changing JSON-RPC message schemas.

---

## 3. Touch Surfaces & Semantic Grouping

The implementation spans five primary semantic surfaces:

### A. CLI Binary Fixture Resolution (`baoclaw-core/src/bin/`)

- `bao-team.rs`:
  - Update `load_registry()` to search `$BAOCLAW_HOME/fixtures/dag_registry.json` and `~/.baoclaw/fixtures/dag_registry.json` before repository fallback.
  - Update `resolve_dag_path()` error messaging to avoid misleading repo-only candidate output.

### B. Engine & Catalog Layers (`baoclaw-core/src/`)

- `engine/catalog/layers/prompts.rs`: Update `PromptDagLayer::scan()` candidate list to search global fixtures before relative repo paths.
- `shared_client/team.rs`: Update `execute_team_scm()` DAG resolution candidate list.

### C. Skill Definitions (`.baoclaw/skills/` & `~/.baoclaw/skills/`)

- `.baoclaw/skills/team-orchestration/SKILL.md`:
  - Replace all `cargo run --bin bao-team -- ...` occurrences with `bao-team ...`.
  - Replace `code-tandem` reference with standard project registry documentation.
  - Replace hardcoded `/home/aristo/Projects/renAI` path with generic example path.
- `~/.baoclaw/skills/team-orchestration/SKILL.md`: Synchronize with repo skill updates.

### D. Installer & Launchers (`install.sh`)

- `install.sh`:
  - In `BIN_DIR/baoclaw` launcher: `export BAOCLAW_HOME`, `export BAOCLAW_TEAM_BIN`, `export PATH="$BAOCLAW_HOME/bin:$PATH"`.
  - In `make_launcher()` helper: export `BAOCLAW_HOME` and update `PATH`.
  - Ensure `bao-team` is consistently copied to `$INSTALL_DIR/bin/` and symlinked to `$BIN_DIR/`.

### E. Documentation & Build Tooling (`AGENTS.md` & `Makefile`)

- `AGENTS.md`: Update live daemon deployment snippet to include `cp target/release/bao-team ~/.baoclaw/bin/`.
- `Makefile`: Update `build` target or add unified install/deploy target for both binaries.

---

## 4. Architecture & Resolution Flow

```text
BEFORE FIX:
[User / Agent in /tmp or /Projects/my-app]
         │
         ▼
[Runs: cargo run --bin bao-team] ──► Fails: Cannot find Cargo.toml
         │
         ▼
[Searches disk for BaoClaw repo directory]
         │
         ▼
[Or runs installed 'bao-team match'] ──► Calls load_registry()
                                                │
                                                ▼ Checks tests/fixtures/
                                                  (Fails with: Cannot find dag_registry.json)

AFTER FIX:
[User / Agent in /tmp or /Projects/my-app]
         │
         ▼
[Runs: bao-team <cmd>] (Resolved via ~/.local/bin or PATH)
         │
         ▼
[Candidate Search Order]:
  1. $BAOCLAW_HOME/fixtures/dag_registry.json
  2. ~/.baoclaw/fixtures/dag_registry.json
  3. <cwd>/.baoclaw/fixtures/dag_registry.json
  4. <cwd>/tests/fixtures/dag_registry.json (Dev fallback only)
         │
         ▼
✅ Success: Loads registered archetypes & executes hermetically!
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: `bao-team.rs` Fixture Resolution

- [x] In `baoclaw-core/src/bin/bao-team.rs::load_registry`, add `$BAOCLAW_HOME` and `~/.baoclaw` fixture candidates:
  ```rust
  let mut candidates = Vec::new();
  if let Ok(baoclaw_home) = std::env::var("BAOCLAW_HOME") {
      candidates.push(format!("{}/fixtures/dag_registry.json", baoclaw_home));
      candidates.push(format!("{}/templates/dag_registry.json", baoclaw_home));
  }
  if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
      candidates.push(format!("{}/.baoclaw/fixtures/dag_registry.json", home));
      candidates.push(format!("{}/.baoclaw/templates/dag_registry.json", home));
  }
  // Local project or development repo fallbacks
  candidates.push("tests/fixtures/dag_registry.json".to_string());
  candidates.push("baoclaw-core/tests/fixtures/dag_registry.json".to_string());
  ```
- [x] In `bao-team.rs::resolve_dag_path`, prioritize global fixtures before repo fallbacks.

### Phase 2: Engine & Prompt Layer Fixtures

- [x] In `baoclaw-core/src/engine/catalog/layers/prompts.rs`, update `registry_candidates` in `PromptDagLayer::scan`:
  - Check `.baoclaw/dags/registry.json` and `.baoclaw/fixtures/dag_registry.json` first.
  - Check `$BAOCLAW_HOME/fixtures/dag_registry.json` and `~/.baoclaw/fixtures/dag_registry.json`.
  - Retain `tests/fixtures` and `baoclaw-core/tests/fixtures` only as dev fallbacks.
- [x] In `baoclaw-core/src/shared_client/team.rs`, ensure `execute_team_scm` resolves DAG files from global fixtures before attempting repo-relative directories.

### Phase 3: Agent Skill Correction

- [x] In `.baoclaw/skills/team-orchestration/SKILL.md`:
  - Replace `cargo run --bin bao-team -- validate ...` with `bao-team validate ...`.
  - Replace `cargo run --bin bao-team -- dot ...` with `bao-team dot ...`.
  - Replace `cargo run --bin bao-team -- run ...` with `bao-team run ...`.
  - Replace `cargo run --bin bao-team -- catalog ...` with `bao-team catalog ...`.
  - Clean up line 92: change `registered in code-tandem` to `registered in project registry`.
  - Clean up line 114: change `"/home/aristo/Projects/renAI"` to `"/path/to/target/project"`.
- [x] Synchronize changes to `~/.baoclaw/skills/team-orchestration/SKILL.md`.

### Phase 4: Installer & Launchers

- [x] In `install.sh`:
  - Update `BIN_DIR/baoclaw` launcher:
    ```bash
    export BAOCLAW_HOME="${BAOCLAW_HOME:-$HOME/.baoclaw}"
    export BAOCLAW_CORE_BIN="$BAOCLAW_HOME/bin/baoclaw-core"
    export BAOCLAW_TEAM_BIN="$BAOCLAW_HOME/bin/bao-team"
    export PATH="$BAOCLAW_HOME/bin:$BIN_DIR:$PATH"
    ```
  - Update `make_launcher()` to export `BAOCLAW_HOME`, `BAOCLAW_TEAM_BIN`, and update `PATH`.
  - Ensure `$INSTALL_DIR/bin/bao-team` is always copied and symlinked to `$BIN_DIR/bao-team`.

### Phase 5: Documentation & Makefile

- [x] In `AGENTS.md`: Update deployment instructions:
  ```markdown
  - Deploy to the live daemon: `cargo build --release`, then
    `cp target/release/baoclaw-core target/release/bao-team ~/.baoclaw/bin/` and restart the daemon
    **and the gateways** (they exit when the daemon socket drops).
  ```
- [x] In `Makefile`: Update `team-build` and `build` recipes for release transparency.

### Phase 6: Verification & Testing

- [x] Run `cargo check --bin bao-team` and `cargo test --bin bao-team`.
- [x] Test `bao-team match "test"` from `/tmp` (outside the repo) — verify it loads `~/.baoclaw/fixtures/dag_registry.json` cleanly.
- [x] Run `npx prettier --check` on modified markdown and script files.
- [x] Verify `git diff` and `git status`.

---

## 6. Acceptance Criteria

1. **Given** any directory outside the BaoClaw repository (e.g. `/tmp` or a separate project), **when** `bao-team match "代码审查"` is executed, **then** it successfully loads `dag_registry.json` from `~/.baoclaw/fixtures/` and displays the matching workflow without error.
2. **Given** an AI agent equipped with the `team-orchestration` skill, **when** asked to validate or run a DAG, **then** it executes `bao-team validate` or `bao-team run` directly instead of searching for `Cargo.toml` or running `cargo run`.
3. **Given** the daemon launched via `baoclaw`, **when** child processes inspect environment variables, **then** `BAOCLAW_HOME` and `BAOCLAW_TEAM_BIN` are exported and valid paths.
4. **Given** a developer following `AGENTS.md`, **when** deploying a release build, **then** both `baoclaw-core` and `bao-team` are copied to `~/.baoclaw/bin/`.

---

## 7. Rollout and Rollback

- **Rollout**: Direct drop-in fix. Fully backward-compatible; existing development repository workflows continue to function via the fallback candidates.
- **Rollback**: Revert commits touching `bao-team.rs`, `prompts.rs`, `team.rs`, and `install.sh`.

---

## 8. Implementation Log with Deviations

| Date       | Task                                   | Done | Deviation                               | Rationale                                                                                                                             | Follow-up                                |
| ---------- | -------------------------------------- | ---- | --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------- |
| 2026-10-07 | Plan Specification                     | Yes  | None                                    | Initial bugfix plan definition                                                                                                        | Proceed to execution                     |
| 2026-10-07 | Phase 1: bao-team Fixture Resolution   | Yes  | None                                    | Prioritized $BAOCLAW_HOME and ~/.baoclaw/fixtures/ before repo paths                                                                  | Verified with unit tests                 |
| 2026-10-07 | Phase 2: Engine & Prompt Layers        | Yes  | Hermetic scan scoping                   | PromptDagLayer::scan kept scoped to project_root to prevent test pollution                                                            | test_prompt_layer_scan hermetic pass     |
| 2026-10-07 | Phase 3: Agent Skill Correction        | Yes  | None                                    | Replaced cargo run with bao-team and cleaned legacy refs                                                                              | Synced to ~/.baoclaw/skills/             |
| 2026-10-07 | Phase 4: Installer & Launchers         | Yes  | Fallback build                          | Added fallback release build for bao-team if missing                                                                                  | Synced to ~/.local/bin/baoclaw           |
| 2026-10-07 | Phase 5: Documentation & Build Tooling | Yes  | None                                    | Updated AGENTS.md and Makefile build targets                                                                                          | Verified docs consistency                |
| 2026-10-07 | Phase 6: Verification & Deployment     | Yes  | None                                    | Tested bao-team match/validate from /tmp outside repo; deployed release bins                                                          | All tests & linters clean                |
| 2026-10-07 | Review & Hardening Audit               | Yes  | cmd_validate bare name & CLI ergonomics | Discovered validate/dot bypassing resolve_dag_path; added auto-resolution, bounds check, clean --help exit, and updated docs/TEAMS.md | 21 unit tests passed; verified from /tmp |

---

## 9. Definition of Done

- All 6 root causes addressed across code, skills, installer, and documentation.
- `bao-team match` verified working from `/tmp`.
- All binary and library tests pass (`cargo test --bin bao-team`, `cargo check`).
- Linter clean (`cargo clippy`, `prettier`).

---

## See also

- [Plan 07D: Hybrid Cockpit & Gateway SDK](07d-bao-team-cockpit-and-gateways.md)
- [Plan 11: Multi-Workspace & Project Discovery Tool](2026-10-05-runtime-tools-11-project-tool.md)
- [Plan 14: TUI Time-Travel & Why Navigator](2026-10-05-team-orchestration-14-tui-time-travel-and-why-navigator.md)

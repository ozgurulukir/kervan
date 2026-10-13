# Plan 08C: Multi-Project Fleet Management & Natural Language Dispatch

> **Target:** `baoclaw-core` (`tools/builtins/team_tool.rs`, `shared_client/team.rs`, `shared_client/projects.rs`), `ts-ipc/cli/commands/project.ts`, `ts-ipc/gateway/commandBridge.ts`, `docs/TEAMS.md`  
> **Status:** Completed  
> **Prerequisites:** Plan 08A (Object Sessions) & Plan 08B (Home Base Session)  
> **Hermetic Test Scope:** `cargo test --lib tools::builtins::team_tool`, `npm test`

---

## 1. Objective

1. Enable **Multi-Project Dispatch**: Extend `TeamTool` with an optional `project` parameter (name, prefix, or directory path) so the Home Agent or user can dispatch autonomous teams directly into any registered project repository without leaving their current context.
2. Enforce **Multi-Repo Concurrency & Isolation**: Guarantee that concurrent teams running in Project A (`/apps/backend`) and Project B (`/apps/frontend`) operate with independent working directories, git trees, and project-local memories (`.baoclaw/memory.jsonl`).
3. Modernize `/projects` into an intuitive **Workspace Fleet Manager**:
   - High-signal listing showing registered repositories and active background teams.
   - Quick numeric/name switching (`/project focus <id>`).
   - Deep inspection card on demand (`/project status <id>`).
4. Implement **Progressive Disclosure UX**: High-level executive cards for chat/mobile surfaces (`[backend] Auth API updated... ✅`), keeping raw execution traces accessible on-demand (`/team status <id>`).
5. Update canonical documentation across `docs/TEAMS.md`, `docs/FEATURES.md`, `docs/USAGE.md`, and `README.md`.

---

## 2. Deliverables & Changes

### 2.1 `TeamTool` Project Targeting (`baoclaw-core/src/tools/builtins/team_tool.rs`)

1. Extend `TeamToolInput` schema:
   ```json
   {
     "mode": "parallel | sequence | dag",
     "task": "Task description or DAG filename",
     "project": "backend", // Optional: project name, prefix, or path
     "agents": [ ... ],
     "count": 2
   }
   ```
2. Resolution in `TeamTool::execute`:
   - If `project` is provided, query `ProjectRegistry` to resolve the target project's canonical `cwd`.
   - Bind team execution to resolved `cwd`.
   - If omitted, default to current engine's `cwd` (100% backward compatible).

### 2.2 Daemon IPC Multi-Project Handling (`baoclaw-core/src/shared_client/team.rs`)

In `scm_team_spawn_and_run`:

1. Check `project` field in JSON params.
2. If set, resolve canonical target directory and instantiate target project's local `MemoryStore` for the team.
3. Spawn team workers with isolated project working directory.

### 2.3 Modernized `/projects` Fleet Command (`ts-ipc/cli/commands/project.ts` & `commandBridge.ts`)

1. `/projects` or `/project list`:
   ```text
   📂 Registered Projects:
   1. backend   (/apps/backend-api)  — 🟢 Idle
   2. web       (/apps/web-client)   — ⏳ Active Team (team-8a1c)
   3. docs      (/docs/site)         — ⚪ Idle
   ```
2. `/project focus <name | index>`: Switches client interactive focus.
3. `/project status <name>`: Displays project card with active teams, recent deliverables, and repository status.

### 2.4 Progressive Disclosure UX on Chat Surfaces (`ts-ipc/gateway/commandBridge.ts`)

1. Format multi-project dispatch summaries:
   ```text
   🚀 Dispatched tasks across workspaces:
   • [backend]  Auth endpoint updated... ✅
   • [web]      Login button integrated... ⏳
   ```
2. Interactive drill-down via existing `/team status <id>` without flooding the user's primary chat channel.

### 2.5 Canonical Documentation Updates

1. `docs/TEAMS.md`: Add "Multi-Project & Fleet Orchestration" section with polyrepo examples.
2. `docs/FEATURES.md`: Document `/project` modernized command set and multi-project dispatch flags.
3. `docs/USAGE.md`: Add walkthrough for orchestrating multi-repo tasks from Home Base.
4. `README.md`: Update feature overview.

---

## 3. Hermetic Tests

1. `test_team_tool_resolves_target_project_cwd`: Asserts `TeamTool` correctly maps `"backend"` to `/mock/backend` via `ProjectRegistry`.
2. `test_team_tool_defaults_to_caller_cwd`: Asserts omitted project parameter defaults to caller's current working directory.
3. `test_multiproject_concurrent_teams_hermetic_isolation`: Runs two mock teams in parallel on two isolated temp directories, asserting zero memory/file cross-talk.
4. `test_projects_command_fleet_formatting`: Verifies `/projects` renders registered projects with active team badges cleanly.

---

## 4. Verification Gate

```bash
cargo check --manifest-path baoclaw-core/Cargo.toml
cargo clippy --manifest-path baoclaw-core/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path baoclaw-core/Cargo.toml --lib tools::builtins::team_tool
cargo test --manifest-path baoclaw-core/Cargo.toml --lib engine::projects
npm run typecheck
npm test
```

---

## 5. Implementation & Verification Log

- **`ProjectRegistry` & Resolver:**
  - Added hermetic constructor `new_with_path(PathBuf)` and query resolution helper `find_project(query)` supporting ID prefix, exact CWD, directory basename, description substring, and canonical paths.
  - Verified with `test_find_project_resolution_variants` (passed).
- **`TeamTool` Project Targeting & Isolation:**
  - Added optional `project` parameter to schema and prompt.
  - Added target project resolution, CWD binding, and isolated project-local `MemoryStore` attachment (`.baoclaw/memory.jsonl`).
  - Output metadata now captures `target_cwd` and `project`.
  - Added hermetic tests `test_team_tool_resolves_target_project_cwd`, `test_team_tool_defaults_to_caller_cwd`, and `test_multiproject_concurrent_teams_hermetic_isolation` (all passed).
- **Daemon IPC & Fleet RPCs:**
  - Added `ClientMethod::ProjectsStatus` and `scm_projects_status` returning project details, `active_teams`, and `recent_teams`.
  - Updated `scm_projects_list` to enrich projects with active background teams.
  - Enhanced `scm_projects_switch` to handle `focus ` prefix, 1-based index resolution, and fallback hash prefix matching.
  - Updated `scm_team_spawn` and `scm_team_spawn_and_run` to accept and bind target `project`.
- **TypeScript Surfaces & Workspace Fleet Manager:**
  - Added `ts-ipc/cli/commands/project.ts` with `list`, `status`, `focus`, `new`, and `desc` subcommands.
  - Modernized `cmd_projects` in `ts-ipc/cli.ts` with active background team badges (`🟢 Idle`, `⏳ Active Team (team-xyz)`).
  - Updated `ts-ipc/gateway/commandBridge.ts` with fleet listing, status inspection cards, and `/project` alias.
  - Added `test_projects_command_fleet_formatting` verifying fleet list, active team badges, and status inspection card formatting.
  - Updated protocol contract parity tests (93 distinct RPC methods verified).
- **Documentation:**
  - Updated `docs/TEAMS.md` with Section 6 "Multi-Project Fleet Orchestration & Natural Language Dispatch".
  - Updated `docs/FEATURES.md` with Workspace Fleet Manager details and `/project` command entries.
  - Updated `docs/USAGE.md` with Section 8 "Workspace Fleet Management & Polyrepo Dispatch".
  - Updated `README.md` documentation index and overview.
- **Verification Gates Passed:**
  - `cargo check`: 0 warnings, 0 errors.
  - `cargo clippy --all-targets --all-features -- -D warnings`: Clean.
  - `cargo test --lib tools::builtins::team_tool`: 8 passed (including `test_team_tool_resolves_home_target`).
  - `cargo test --lib engine::projects`: 1 passed (`test_find_project_resolution_variants`).
  - `cargo test --lib ipc::router`: 52 passed.
  - `npm run typecheck`: 0 errors across all 6 workspaces.
  - `npm test`: 101 passed in `ts-ipc`, all gateway tests passed.
  - `cargo fmt --check`: Clean.
  - `prettier --check`: Clean across all touched TS and markdown files.

- **Diff Review Findings & Resolutions:**
  1. _Trailing Slash Normalization in Project Resolution:_
     - Found: Target queries with trailing slashes (e.g. `"backend-api/"` or `"/workspace/apps/backend-api/"`) failed basename and path matching because `Path::file_name()` produced unslashed names.
     - Fixed: Added `trim_end_matches('/')` normalization in `ProjectRegistry::find_project` and verified in unit tests.
  2. _Path Normalization for Team Fleet Status:_
     - Found: `scm_projects_list` and `scm_projects_status` matched `t.cwd` via direct string equality (`== Some(&p.cwd)`), vulnerable to trailing slash mismatches.
     - Fixed: Updated to compare canonical `Path::new(t_cwd) == Path::new(&p.cwd)`.
  3. _Home HQ Target Support across Multi-Project RPCs:_
     - Found: Running `/project status home` returned an error because "home" was not an entry in `projects.json`.
     - Fixed: `scm_projects_status` synthesizes the Home HQ entry with its running/recent background teams. `TeamTool`, `scm_team_spawn`, and `scm_team_spawn_and_run` resolve `"home"` to the home directory with global memory binding. Added `test_team_tool_resolves_home_target`.
     - Fixed: `scm_projects_switch` strips `switch ` prefix in addition to `focus ` and performs case-insensitive comparison for `"home"`.
  4. _Bare `/project status` Defaulting:_
     - Found: Bare `/project status` errored on missing target even if a project session was already active.
     - Fixed: Defaulted bare status to the active or last visited project in `commandBridge.ts` and `cli/commands/project.ts`.
  5. _Gateway Multi-Project Team Dispatch:_
     - Found: Gateway `/team run` did not support targeting projects via natural language or flag.
     - Fixed: Supported `in <project>` and `--project <project>` in `handleTeam("run")`, forwarding `project` to `teamSpawnAndRun`, returning `cwd` and `project` in the response, and rendering target project badges in the output card. Added unit tests in `commandBridge.test.ts`.

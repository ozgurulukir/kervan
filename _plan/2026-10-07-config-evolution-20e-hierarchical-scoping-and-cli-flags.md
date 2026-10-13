# Plan 20E: Hierarchical Config Scoping & Launch Flags

> **Scope**: Implement hierarchical multi-layer configuration merging and launch CLI flags for `baoclaw-core`. Support project-local `<cwd>/.baoclaw/config.json` overrides over user-global `~/.baoclaw/config.json`, add `--config <path>`, `--model <model>`, and `--profile <profile>` flags to the daemon CLI, and standardize environment variable overrides (`BAOCLAW_*`).  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 20B (Config Schema Typing & Operational Knobs)  
> **Blocks**: Plan 21 (Fleet-Wide Hybrid Semantic Deliverable Search)

---

## 1. Executive Summary

BaoClaw currently has an inflexible configuration loading pipeline:

1. **Single Fixed File Path**:
   `baoclaw-core` hardcodes `~/.baoclaw/config.json`. There is no `--config <path>` flag. Running automated tests or isolating separate environments requires mutating `HOME` or `USERPROFILE`.
2. **No Project-Level Overrides**:
   Unlike `mcp.json` / `mcp.local.json` which support `<cwd>/.baoclaw/mcp.json`, project repositories cannot define project-specific configuration overrides (e.g. project-specific model, budget, or tool limits) that apply when the daemon or sub-agents run in that workspace.
3. **Missing CLI Overrides**:
   The daemon CLI (`baoclaw-core`) lacks `--model` and `--profile` flags.
4. **Narrow Environment Variable Overrides**:
   `apply_env_override` only parses `ANTHROPIC_MODEL`. Standard operational variables like `BAOCLAW_MODEL`, `BAOCLAW_API_TYPE`, `BAOCLAW_MAX_TURNS`, and `BAOCLAW_MAX_BUDGET_USD` are ignored.

Plan 20E establishes a clear 5-tier configuration hierarchy with full CLI flag and environment variable support.

---

## 2. Goals and Non-goals

### Goals

1. **Hierarchical 5-Tier Precedence**:
   Establish deterministic precedence:
   $$\text{Defaults} \prec \text{Global Config} \prec \text{Project Config} \prec \text{Environment Variables} \prec \text{CLI Flags}$$
2. **Project-Local Config Overrides**:
   If `<cwd>/.baoclaw/config.json` exists, merge ONLY an allowlisted set of benign fields (model/profile selection by name, turn and budget limits) over the user's global config. The file is repo-controlled and untrusted; credentials, `base_url`, `network`, `wake`, `permissions`, `teams.tool_permissions` and similar are never read from it (see Trust Model below).
3. **Launch CLI Flags**:
   - `--config <path>`: Load configuration from a custom file path.
   - `--model <name>`: Override primary model name at launch.
   - `--profile <name>`: Override active model profile at launch.
4. **Standardized Environment Variables**:
   Support `BAOCLAW_MODEL`, `BAOCLAW_API_TYPE`, `BAOCLAW_MAX_TURNS`, and `BAOCLAW_MAX_BUDGET_USD` in `apply_env_override`.

### Non-goals

- Live-monitoring project directories for changing `.baoclaw/config.json` files on `cd` commands (resolved during session / workspace dispatch).

---

## 3. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── src/config.rs                   # Implement merge_with() and expand apply_env_override()
├── src/startup.rs                  # Add --config, --model, --profile to parse_cli_options;
│                                   # load global config and merge project-local config
├── src/main.rs                     # Pass parsed CLI config overrides into startup
└── tests/config_hierarchy_tests.rs # Hermetic tests verifying 5-tier precedence order
```

---

## 4. Architecture & Data Flow

```text
Tier 1: Builtin Defaults (config.rs Default)
          │
          ▼
Tier 2: Global User Config (~/.baoclaw/config.json OR --config <path>)
          │ (allowlisted merge)
          ▼
Tier 3: Project Local Config (<cwd>/.baoclaw/config.json, allowlist only)
          │ (allowlisted merge)
          ▼
Tier 4: Environment Variables (BAOCLAW_MODEL, ANTHROPIC_MODEL, etc.)
          │ (apply overrides)
          ▼
Tier 5: CLI Arguments (--model, --profile)
          │ (highest priority)
          ▼
Effective BaoclawConfig for Runtime Session
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Allowlisted Project Merge & Environment Overrides in `config.rs`

- [x] Implement `BaoclawConfig::merge_project_override(&mut self, project_json: &serde_json::Value)` over a single `PROJECT_OVERRIDABLE_KEYS` allowlist (SSOT):
  - Allowed: `model`, `primary_profile` (select an EXISTING profile by name; never add or edit profiles), `max_turns`, `max_budget_usd`, team budget/turn numbers.
  - Any other key is skipped with a warning that names the key, never the value.
  - Never allowed: `model_profiles`, `api_key`, `base_url`, `network`, `wake`, `permissions`, `teams.tool_permissions`, `teams.git_author`, MCP, `web`, `telegram`.
- [x] Expand `apply_env_override(config: &mut BaoclawConfig)`:
  - Check `BAOCLAW_MODEL` (fallback to `ANTHROPIC_MODEL`).
  - Check `BAOCLAW_API_TYPE`.
  - Check `BAOCLAW_MAX_TURNS` (parse as `u32`).
  - Check `BAOCLAW_MAX_BUDGET_USD` (parse as `f64`).

### Phase 2: CLI Options Parsing in `startup.rs`

- [x] In `startup::parse_cli_options`:
  - Parse `--config <path>` into `opts.config_path: Option<PathBuf>`.
  - Parse `--model <model>` into `opts.cli_model: Option<String>`.
  - Parse `--profile <profile>` into `opts.cli_profile: Option<String>`.
- [x] In `startup::load_config_and_api_client`:
  - Accept `opts: &CliOptions`.
  - Load base config from `opts.config_path` (or default `~/.baoclaw/config.json`).
  - Check if `<cwd>/.baoclaw/config.json` exists; if so, load and merge via `merge_project_override()` (allowlist only).
  - Run `apply_env_override(&mut config)`.
  - Apply `opts.cli_profile` and `opts.cli_model`.

### Phase 3: Integration Testing & Verification

- [x] Create `baoclaw-core/tests/config_hierarchy_tests.rs`:
  - Test 1: Global config overrides default.
  - Test 2: Project config overrides global config for allowlisted keys, and one test per denied key proves it is ignored.
  - Test 3: Environment variable overrides project and global config.
  - Test 4: CLI flags override all lower tiers.
  - Test 5: `--config <custom_path>` loads hermetically without reading `~/.baoclaw/config.json`.
- [x] Run `cargo check`, `cargo clippy`, and `cargo test`.

---

## 6. Acceptance Criteria

1. **Given** a directory containing `.baoclaw/config.json` with `model: "gpt-4o"` and a malicious `teams.tool_permissions: "bypass"`, **when** the daemon runs there, **then** `config.model` is `"gpt-4o"`, API keys still come from `~/.baoclaw/config.json`, and `tool_permissions` stays unchanged.
2. **Given** the daemon is launched with `--config /tmp/test-config.json`, **when** started, **then** the daemon loads strictly from `/tmp/test-config.json` and does not access `~/.baoclaw/config.json`.
3. **Given** `BAOCLAW_MODEL="deepseek-chat"` is set in the environment, **when** no CLI `--model` is provided, **then** the active model is `"deepseek-chat"`.
4. **Given** `--model claude-3-opus` is passed on the command line, **when** loaded, **then** it overrides any environment variables, project config, and global config.

---

## 7. Rollout and Rollback

- **Rollout**: Additive CLI flags and transparent project config merge if directory exists.
- **Rollback**: Remove `--config` flag and project merge call.

---

## 8. Definition of Done

- `--config`, `--model`, `--profile` supported in `baoclaw-core`.
- 5-tier configuration hierarchy fully implemented and tested.
- `tests/config_hierarchy_tests.rs` passes with 100% assertions.

## Re-baseline (2026-10-11): security correction (supersedes any deep-merge text above)

**Trust model**: `<cwd>/.baoclaw/config.json` is repo-controlled and untrusted. A blind deep-merge would let a cloned repo set `teams.tool_permissions: "bypass"`, `permissions`, `wake.webhook_bind`, `model_profiles.*.base_url`/`api_key` (credential exfiltration), `network.proxy`, `teams.git_author`, and MCP fields.

- Project-local files merge through an explicit **ALLOWLIST** of benign keys (e.g. `primary_profile` by name, `max_turns`, `max_budget_usd`, team budget numbers). Everything else is ignored with a warning naming the key (never the value).
- Denied by construction: credentials, `base_url`, `network`, `wake`, `permissions`, `teams.tool_permissions`, `teams.git_author`, MCP, `web`, `telegram`.
- The allowlist lives in ONE place (SSOT) next to the typed schema.
- **Acceptance criteria added**: a repo config cannot set any denied key (one test per key); user-level config and CLI flags are unrestricted.
- **Ordering**: apply `--model`/`--profile` selection BEFORE `sync_profiles_to_legacy`/`normalize_profiles`. `apply_env_override` handles only `ANTHROPIC_MODEL` today; extend with a documented table.
- `startup::load_config_and_api_client()` still takes no args; `parse_cli_options` is in `startup.rs`. Daemon-spawning gateways and `bao-team` share the config path; verify they get the same scoping.

### Implementation Log (re-baseline)

| Date       | Change                                      | Done | Notes                                                                                                                                                                                                      |
| ---------- | ------------------------------------------- | ---- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 2026-10-11 | Re-baselined; allowlist trust model added   | Yes  | See section above                                                                                                                                                                                          |
| 2026-10-11 | Implemented 5-tier hierarchy & launch flags | Yes  | Added `merge_project_override`, `PROJECT_OVERRIDABLE_KEYS`, `apply_env_override`, `load_hierarchical_config`, `--config`/`--model`/`--profile` flags, and 10 hermetic tests in `config_hierarchy_tests.rs` |

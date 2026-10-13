# Plan 20B: Config Schema Typing & Operational Knobs

> **Scope**: Unify and strongly type all configuration domains in `baoclaw-core` (`BaoclawConfig`). Elevate untyped `extra` sections (`permissions`, `memory`, `gateways`, `search`, `image`, `network`) into first-class Rust structs, eliminate manual disk re-reads in runtime memory tools, and expose hardcoded operational constants (LLM API call timeout, catalog debounce/lag, team duration limit, proxy) as documented configuration knobs with backwards-compatible defaults.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 20 (Ephemeral Git Worktrees), Step 7 (Core Dual-Persona)  
> **Blocks**: Plan 20C (Hot-Reload), Plan 20D (TS SDK), Plan 20E (Hierarchical Scoping), Plan 21 (Hybrid Search)

---

## 1. Executive Summary

BaoClaw's configuration subsystem has accumulated schema blind spots where crucial operational configurations bypass `BaoclawConfig` or live inside the unstructured `extra: HashMap<String, Value>` bucket:

1. **`permissions`**: [`ToolPermissionContext`](file:///home/aristo/Projects/BaoClaw-personal/baoclaw-core/src/permissions/manager.rs) is a rich struct, but is stored as an untyped JSON Value in `extra["permissions"]`.
2. **`memory`**: [`DecayConfig`](file:///home/aristo/Projects/BaoClaw-personal/baoclaw-core/src/engine/memory/decay.rs) completely bypasses `BaoclawConfig`, reading `~/.baoclaw/config.json` directly from disk on every `MemorySearchTool` invocation.
3. **`gateways`**: `telegram`, `feishu`, `whatsapp`, and `web` settings are documented in `docs/CONFIGURATION.md` but completely unmodeled in Rust core.
4. **Tools & Operational Limits**: `WebSearchTool` and `ImageGenTool` ignore `config.json` credentials and only read environment variables. Furthermore, the model API call timeout is hardcoded to 300s (`API_CALL_TIMEOUT_SECS = 300` in `engine/failover.rs`), catalog debounce is hardcoded to 300ms, and team run duration is hardcoded to 900s.

Plan 20B establishes complete typing and knob availability in `baoclaw-core` without touching IPC mutation or TypeScript gateways yet.

---

## 2. Goals and Non-goals

### Goals

1. **Type Completeness**: Provide strongly typed Rust representations in `baoclaw-core/src/config.rs` for `permissions`, `memory`, `gateways`, `search`, `image`, and `network`.
2. **Eliminate Redundant Disk I/O**: Plumb loaded `memory: DecayConfig` from `BaoclawConfig` directly into `MemoryStore` and `MemorySearchTool`, removing `DecayConfig::load()` disk reads.
3. **Expose Operational Knobs**:
   - `network.api_timeout_secs` (replaces hardcoded 300s LLM API call timeout).
   - `catalog.debounce_ms` (replaces hardcoded 300ms) & `catalog.max_lag` (replaces hardcoded 10,000).
   - `teams.max_team_duration_secs` (replaces hardcoded 900s).
   - `network.proxy` & `network.http1_only` for controlled outbound proxying.
4. **Backward Compatibility**: Preserve existing flat configs, model profiles, and forward-compatible `extra` fields.

### Non-goals

- Implementing runtime JSON-RPC reload or set methods (deferred to Plan 20C).
- Refactoring TypeScript surfaces or gateways (deferred to Plan 20D).
- Implementing multi-layer file merging or launch CLI flags (deferred to Plan 20E).

---

## 3. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── src/config.rs                   # Primary: Add GatewaysConfig, SearchConfig, ImageConfig, NetworkConfig,
│                                   # and typed permissions & memory fields to BaoclawConfig
├── src/engine/failover.rs          # Plumb network.api_timeout_secs to API calls
├── src/engine/memory/store.rs      # Accept DecayConfig from SharedState / BaoclawConfig
├── src/engine/memory/decay.rs      # Mark DecayConfig::load as deprecated fallback
├── src/tools/builtins/
│   ├── memory_search_tool.rs       # Use memory store's configured DecayConfig
│   ├── web_search_tool.rs          # Fallback: search.brave_api_key -> BRAVE_SEARCH_API_KEY
│   ├── image_gen_tool.rs           # Fallback: image config -> profile credentials -> env vars
│   └── team_tool.rs                # Read teams.max_team_duration_secs
└── tests/config_schema_tests.rs    # New hermetic test suite verifying serde round-trip
```

---

## 4. Architecture & Data Flow

```text
~/.baoclaw/config.json
          │
          ▼
┌────────────────────────────────────────────────────────┐
│                   BaoclawConfig                        │
├────────────────────────────────────────────────────────┤
│ • model_profiles / primary_profile / fallback_profiles │
│ • permissions: Option<ToolPermissionContext>   [NEW]   │
│ • memory: DecayConfig                          [NEW]   │
│ • gateways: GatewaysConfig                     [NEW]   │
│     ├── telegram: TelegramConfig                       │
│     ├── feishu: FeishuConfig                           │
│     ├── whatsapp: WhatsAppConfig                       │
│     └── web: WebConfig                                 │
│ • search: SearchConfig                         [NEW]   │
│ • image: ImageConfig                           [NEW]   │
│ • network: NetworkConfig                       [NEW]   │
│ • teams: TeamsConfig (max_team_duration_secs)  [NEW]   │
│ • catalog: CatalogConfig (debounce_ms, max_lag)[NEW]   │
│ • extra: HashMap<String, Value> (unknown keys)         │
└───────────────────────────┬────────────────────────────┘
                            │
              ┌─────────────┴─────────────┐
              ▼                           ▼
      [UnifiedClient]              [Builtin Tools]
  (network.api_timeout_secs)    (Search, Image, Teams, Memory)
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Struct Definitions in `config.rs`

- [x] Define `GatewaysConfig` with sub-structs:
  - `TelegramConfig { token: Option<String>, allowed_chat_ids: Vec<i64> }`
  - `FeishuConfig { app_id: Option<String>, app_secret: Option<String>, allowed_chat_ids: Vec<String> }`
  - `WhatsAppConfig { enabled: bool, phone_number: Option<String>, allow_from: Vec<String>, dm_policy: String, group_policy: String, max_queue_size: usize, reconnect_max_ms: u64, shared_session_id: String, media_enabled: bool, media_max_size_mb: usize, proxy: Option<String> }`
  - `WebConfig { token: Option<String>, host: Option<String>, port: Option<u16> }`
- [x] Define `SearchConfig { brave_api_key: Option<String>, timeout_secs: Option<u64> }`.
- [x] Define `ImageConfig { api_key: Option<String>, base_url: Option<String>, model: Option<String>, timeout_secs: Option<u64> }`.
- [x] Define `NetworkConfig { proxy: Option<String>, http1_only: bool, api_timeout_secs: u64 }`.
- [x] Add `permissions: Option<crate::permissions::manager::ToolPermissionContext>` to `BaoclawConfig`.
- [x] Add `memory: crate::engine::memory::DecayConfig` to `BaoclawConfig`.
- [x] Add `gateways: GatewaysConfig`, `search: SearchConfig`, `image: ImageConfig`, `network: NetworkConfig` to `BaoclawConfig`.
- [x] Add `max_team_duration_secs: Option<u64>` (default: 1800) to `TeamsConfig`.
- [x] Add `debounce_ms: u64` (default: 300) and `max_lag: usize` (default: 10,000) to `CatalogConfig`.
- [x] Implement `Default` for all new sub-structs.

### Phase 2: Tool & Engine Plumbing

- [x] In `baoclaw-core/src/engine/failover.rs`, replace hardcoded `API_CALL_TIMEOUT_SECS = 300` with the configured `network.api_timeout_secs`.
- [x] In `baoclaw-core/src/engine/memory/store.rs`, pass `DecayConfig` from `BaoclawConfig` during initialization instead of loading ad-hoc from disk.
- [x] In `baoclaw-core/src/tools/builtins/memory_search_tool.rs`, use `store`'s existing decay configuration instead of `DecayConfig::load()`.
- [x] In `baoclaw-core/src/tools/builtins/web_search_tool.rs`, accept optional `SearchConfig` (resolving key from `search.brave_api_key` before env var).
- [x] In `baoclaw-core/src/tools/builtins/image_gen_tool.rs` and `image_edit_tool.rs`, accept optional `ImageConfig` (resolving from `image.api_key` / model profiles before env var).
- [x] In `baoclaw-core/src/tools/builtins/team_tool.rs`, use `self.config.max_team_duration_secs` for task time ceilings.

### Phase 3: Unit Testing & Verification

- [x] Create `baoclaw-core/tests/config_schema_tests.rs`:
  - Test serialization and deserialization of all new sections.
  - Test backward compatibility with legacy configs missing new sections.
  - Test preservation of custom unknown keys in `extra`.
- [x] Run `cargo check`, `cargo clippy`, and `cargo test`.

---

## 6. Acceptance Criteria

1. **Given** a `config.json` containing `permissions`, `memory`, `gateways`, and `network` sections, **when** parsed via `load_config()`, **then** all fields deserialize into typed structs with zero data loss.
2. **Given** a `config.json` omitting the new sections, **when** parsed, **then** default values (`memory.decay_rate = 0.99`, `network.api_timeout_secs = 300`, `teams.max_team_duration_secs = 900`) are automatically assigned.
3. **Given** `MemorySearchTool::call` executes, **when** recording recall, **then** zero filesystem reads are performed on `config.json`.
4. **Given** `WebSearchTool` or `ImageGenTool`, **when** configured via `config.json`, **then** they successfully operate even if corresponding environment variables are completely unset.

---

## 7. Rollout and Rollback

- **Rollout**: Fully additive. Existing configurations continue loading unmodified.
- **Rollback**: Remove typed struct fields to fall back to `extra` map.

---

## 8. Definition of Done

- All 6 sub-configurations typed and documented.
- Hardcoded timeouts in failover, teams, and catalog replaced with config knobs.
- Redundant disk reads removed from memory tools.
- Unit and integration tests pass with zero clippy warnings.

## Re-baseline (2026-10-11, commits after 8289271)

- **Already typed**: `teams` now has `max_tokens_per_agent`, `max_cost_per_agent` (1.0), `agent_timeout_secs` (900), `tool_permissions` (`read_only` | `inherit` | `bypass`). `wake` is a typed section (`WakeConfig`). Phase 1 lists only the MISSING fields; use `wake`/`teams` as the pattern.
- **Changed defaults** (docs and tests must follow): `teams.default_turn_limit` 50, `teams.max_total_budget_usd` 10.0, `bash_max_timeout_ms` 600000.
- **`teams.max_team_duration_secs`** covers TEAM-TOTAL wall-clock only (distinct from per-agent `agent_timeout_secs`). `team_tool.rs` hardcodes `TeamBudget.max_time_secs = 900` while `types.rs` defaults to 600, and VERIFIED: `max_time_secs` is not enforced anywhere (executor only has a test fixture; `bao-team.rs` just prints it). The task is therefore to ENFORCE a team-total deadline in the executor, then expose it as `teams.max_team_duration_secs` with a default above `agent_timeout_secs`.
- **`permissions`** is still `extra["permissions"]` (loaded in `startup.rs::build_permission_state`, written by `persist_context_to_config`). When typing it, preserve the shared `PermissionManager` Arc used by `teams.tool_permissions = inherit` (`build_team_permission_bridge`).
- **`BAOCLAW_HTTP1_ONLY`** is read in 4 places (`api/client.rs`, `api/openai_client.rs`, `mcp/http.rs`, `web_search_tool.rs`) with inconsistent semantics (`is_ok()` vs `=="1"`). `network.http1_only` consolidates them with ONE semantic.
- **Env-only knob inventory task**: `BAOCLAW_TG_THINKING`, `BAOCLAW_WEB_HOST`, `BAOCLAW_WEB_TOKEN`, `BAOCLAW_TELEGRAM_CWD/SESSION`, `BAOCLAW_SANDBOX_IMAGE`, `BAOCLAW_LOG_FORMAT`, `BAOCLAW_FEISHU_BOT_OPEN_ID`. Decide config key vs env-only for each. Secrets (wake webhook token) stay env-only.
- **Still hardcoded**: `failover.rs API_CALL_TIMEOUT_SECS`, `projection/watcher.rs DEFAULT_DEBOUNCE_MS`, `events/subscribe.rs DEFAULT_MAX_LAG`; `DecayConfig::load()` still reads disk in `memory/store.rs`, `startup.rs`, `memory_search_tool.rs`.
- **Plan 21** needs a typed `catalog.search` section (enabled, provider, max_doc_bytes); add it here.

### Implementation Log (re-baseline)

| Date       | Change                                                                                                  | Done | Notes                                                                                  |
| ---------- | ------------------------------------------------------------------------------------------------------- | ---- | -------------------------------------------------------------------------------------- |
| 2026-10-11 | Re-baselined against post-Plan-20 commits                                                               | Yes  | See section above                                                                      |
| 2026-10-11 | Implemented Plan 20B complete schema typing, zero-I/O memory decay, tool configs, and operational knobs | Yes  | Verified with 7 integration tests in `config_schema_tests.rs`, full test suite passing |

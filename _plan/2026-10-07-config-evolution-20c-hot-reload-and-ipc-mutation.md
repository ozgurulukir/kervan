# Plan 20C: Dynamic Config Hot-Reload & IPC Mutation

> **Scope**: Implement dynamic configuration hot-reloading and runtime mutation for the BaoClaw daemon. Replace static `OnceLock` global caps with thread-safe atomics (`AtomicUsize`, `AtomicU64`), introduce `config.reload` and `config.set` JSON-RPC IPC methods, and provide `/config reload` and `/config set <key> <value>` interactive slash commands in CLI/TUI. Allows updating models, timeouts, concurrency limits, and permissions on a running daemon without process restarts or gateway disconnects.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 20B (Config Schema Typing & Operational Knobs)  
> **Blocks**: Plan 21 (Fleet-Wide Hybrid Semantic Deliverable Search)

---

## 1. Executive Summary

In BaoClaw's current daemon architecture, configuration is essentially write-once at boot:

1. **Static Freezes via `OnceLock`**:
   `TOOL_OUTPUT_THRESHOLD`, `BASH_MAX_TIMEOUT_MS`, and `MAX_PARALLEL_TOOLS` in `baoclaw-core/src/config.rs` are stored in `std::sync::OnceLock`. Once initialized during `startup.rs`, all future setter calls are silent no-ops.
2. **Read-Only IPC Surface**:
   The IPC router provides `config.show` and `config.model` inspection methods, but **no** mutation or reload methods. If an operator edits `~/.baoclaw/config.json` (e.g. to switch primary model, adjust concurrency, or change API keys), the running daemon never observes the change.
3. **Gateway Disconnection Hazard**:
   To apply a configuration change today, the operator must kill `baoclaw-core`. Because all gateway daemons (`telegram`, `feishu`, `whatsapp`, `web`) immediately exit when the daemon socket drops, a simple config tweak requires restarting the entire daemon and gateway fleet.

Plan 20C introduces **Dynamic Config Hot-Reload & IPC Mutation**, allowing operators to reload and modify settings live with zero downtime.

---

## 2. Goals and Non-goals

### Goals

1. **Thread-Safe Runtime Atomics**:
   - Replace `OnceLock<usize>` and `OnceLock<u64>` with `AtomicUsize` and `AtomicU64` with relaxed/acquire-release ordering.
   - Provide live setter functions: `set_tool_output_threshold()`, `set_bash_max_timeout_ms()`, `set_max_parallel_tools()`.
2. **Daemon IPC Reload Endpoint (`config.reload`)**:
   - Re-reads `config.json` from disk, validates JSON syntax, atomically swaps `shared.baoclaw_config`, updates live atomics, and broadcasts a `config/reloaded` notification to all connected clients.
3. **Daemon IPC Mutation Endpoint (`config.set`)**:
   - Updates a specific configuration key (e.g. `max_parallel_tools`, `bash_max_timeout_ms`, `primary_profile`), persists atomically to disk (`json.tmp` + rename with `0600` permissions), and updates in-memory state.
4. **Interactive CLI / TUI Commands**:
   - Add `/config reload` and `/config set <key> <value>` in `ts-ipc/cli.ts` and TUI.

### Non-goals

- Live-reloading Unix domain socket paths or log files (network transport addresses remain bound to the process lifecycle).
- Dynamic hot-reconnection of active in-flight MCP child processes (MCP servers reload via `/mcp refresh`).

---

## 3. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── src/config.rs                   # Replace OnceLocks with AtomicUsize / AtomicU64 + setters
├── src/ipc/router.rs               # Add ConfigReload and ConfigSet { key, value } to ClientMethod
├── src/shared_client/system.rs     # Implement scm_config_reload and scm_config_set
├── src/shared_client/mod.rs        # Wire router dispatch to scm handlers
└── tests/config_ipc_tests.rs       # Hermetic integration tests for config.reload and config.set

ts-ipc/
└── cli.ts                          # Add /config reload and /config set <key> <val> slash commands
```

---

## 4. Architecture & Data Flow

```text
Operator / TUI
      │
      │ /config reload  OR  /config set max_parallel_tools 16
      ▼
[ts-ipc Client]
      │
      │ JSON-RPC: "config.reload" / "config.set"
      ▼
[baoclaw-core IPC Router]
      │
      ├────────────────────────────────────────┐
      ▼                                        ▼
[Atomic Swap & File Sync]             [Live Atomics Updated]
• Parse & validate config.json        • MAX_PARALLEL_TOOLS.store(16)
• Atomic save_to(0600)                • BASH_MAX_TIMEOUT_MS.store(ms)
• Replace SharedState.baoclaw_config  • TOOL_OUTPUT_THRESHOLD.store(n)
      │
      ▼
[Broadcast Event: "config/reloaded"]
      │
      ▼
All Connected Gateways & CLI (Observe live changes without restarting)
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Atomic Primitives in `config.rs`

- [x] Replace `static TOOL_OUTPUT_THRESHOLD: OnceLock<usize>` with `static TOOL_OUTPUT_THRESHOLD: AtomicUsize`.
- [x] Replace `static BASH_MAX_TIMEOUT_MS: OnceLock<u64>` with `static BASH_MAX_TIMEOUT_MS: AtomicU64`.
- [x] Replace `static MAX_PARALLEL_TOOLS: OnceLock<usize>` with `static MAX_PARALLEL_TOOLS: AtomicUsize`.
- [x] Implement `pub fn set_tool_output_threshold(chars: usize)`.
- [x] Implement `pub fn set_bash_max_timeout_ms(ms: u64)`.
- [x] Implement `pub fn set_max_parallel_tools(n: usize)`.
- [x] Update readers (`tool_output_threshold()`, `bash_max_timeout_ms()`, `max_parallel_tools()`) to read with `Ordering::Relaxed`.

### Phase 2: IPC Router & System Handlers in `baoclaw-core`

- [x] In `baoclaw-core/src/ipc/router.rs`:
  - Add `ClientMethod::ConfigReload` (`#[serde(rename = "config.reload")]`).
  - Add `ClientMethod::ConfigSet { key: String, value: serde_json::Value }` (`#[serde(rename = "config.set")]`).
- [x] In `baoclaw-core/src/shared_client/system.rs`:
  - Implement `scm_config_reload`: Re-read `config.json` via `load_config()`, update atomics, swap in `SharedState`, respond with masked config summary.
  - Implement `scm_config_set`: Update JSON field, serialize and validate, write atomically via `save()`, update atomics and `SharedState`.
- [x] In `baoclaw-core/src/shared_client/mod.rs`:
  - Connect match arms for `ClientMethod::ConfigReload` and `ClientMethod::ConfigSet`.

### Phase 3: Interactive CLI / TUI Commands

- [x] In `ts-ipc/cli.ts`:
  - Add `/config reload` handler calling daemon `config.reload`.
  - Add `/config set <key> <val>` handler calling daemon `config.set`.
  - Add masked output formatting to display applied changes.

### Phase 4: Integration Testing & Verification

- [x] Create `baoclaw-core/tests/config_ipc_tests.rs`:
  - Test `config.set` updates in-memory value and verifies on-disk persistence.
  - Test `config.reload` reflects manual file edits without process restart.
  - Test invalid JSON or bad types are rejected with clean error and do not corrupt live config.
- [x] Run `cargo check`, `cargo clippy`, and `cargo test`.

---

## 6. Acceptance Criteria

1. **Given** a running daemon, **when** an operator calls `config.set { "key": "max_parallel_tools", "value": 12 }`, **then** the response confirms success, `max_parallel_tools()` immediately returns 12, and `config.json` contains `12`.
2. **Given** a manual edit to `~/.baoclaw/config.json`, **when** the operator executes `/config reload` in CLI, **then** the running daemon reloads the configuration and subsequent turns use the updated settings without process restart.
3. **Given** a malformed JSON payload sent to `config.set`, **when** processed, **then** an RPC error is returned, the running state is uncorrupted, and disk file remains valid.

---

## 7. Rollout and Rollback

- **Rollout**: Additive IPC methods. No breaking protocol changes.
- **Rollback**: Remove `config.reload` and `config.set` methods; retain atomic getters.

---

## 8. Definition of Done

- Static `OnceLock` values replaced with live atomics.
- `config.reload` and `config.set` RPC endpoints implemented and verified.
- `/config reload` and `/config set` working in CLI.
- All integration tests pass.

## Re-baseline (2026-10-11, commits after 8289271)

- **Lock refactor**: `SharedState.baoclaw_config` is a plain cloned struct (`main.rs`). Swapping needs `Arc<RwLock>`/ArcSwap; add this task and widen the touch surface.
- **Non-reloadable fields** (restart required, reported by `config.reload`): `wake.webhook_bind`, socket paths, API client base URLs already built.
- **Shared Arcs**: reload must not replace the `PermissionManager` Arc shared by `teams.tool_permissions = inherit`; wake limits (`max_concurrent`, intervals) apply to new triggers only.
- **Privileged keys**: `config.set` uses an allowlist. `teams.tool_permissions`, `permissions.*`, `wake.webhook_bind`, `network.*` require an explicit confirmation flag. Secrets (`api_key`, tokens) are never accepted or echoed; responses redact.
- **Naming**: `config.reload` / `config.set` follow the existing dotted precedent (`config.*`, `permissions.*`). Add them to `ts-ipc/protocol/methods.ts`, `payloads.ts`, and `ipc/router.rs`.
- `ConfigShow`/`ConfigModel` in `shared_client/system.rs` stay read-only. The `OnceLock` statics (`TOOL_OUTPUT_THRESHOLD`, `BASH_MAX_TIMEOUT_MS`, `MAX_PARALLEL_TOOLS`) remain the main target.

### Implementation Log (re-baseline)

| Date       | Change                                                                                                                                                                                                   | Done | Notes                                                           |
| ---------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---- | --------------------------------------------------------------- |
| 2026-10-11 | Re-baselined against post-Plan-20 commits                                                                                                                                                                | Yes  | See section above                                               |
| 2026-10-11 | Full Plan 20C implementation: live atomics, SharedState Arc<RwLock>, config.reload & config.set, CLI slash commands, hermetic test suite                                                                 | Yes  | All verification gates and tests passing                        |
| 2026-10-11 | Post-implementation review & hardening: resolved clippy lints, optimized lock acquisition in `scm_config_reload`, updated `docs/CONFIGURATION.md`, `docs/USAGE.md`, and `docs/INTERNALS.md` (Section 10) | Yes  | Complete parity across core, IPC, CLI, tests, and documentation |

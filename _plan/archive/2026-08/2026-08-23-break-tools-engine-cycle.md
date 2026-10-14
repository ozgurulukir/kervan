# Plan: Break the `tools ↔ engine` Dependency Cycle

- **Date:** 2026-08-23
- **Status:** In progress
- **Scope:** `baoclaw-core` (Rust)

## Context

An ast-sql import-matrix analysis showed `baoclaw-core` has clean layering everywhere
except one bidirectional dependency: `tools` imports from `engine` while `engine`
imports from `tools`. The `tools` domain should be a leaf that `engine` orchestrates;
today it cannot be understood or tested without loading all of `engine`.

Offending edges (`tools → engine`, 6 total):

| Location                               | Import                                       | Category                  |
| -------------------------------------- | -------------------------------------------- | ------------------------- |
| `tools/trait_def.rs:8`                 | `engine::file_cache::FileCache`              | shared infra (move)       |
| `tools/trait_def.rs:9`                 | `engine::tool_result_store::ToolResultStore` | shared infra (move)       |
| `tools/builtins/bash_tool.rs:7`        | `engine::sandbox::SandboxConfig`             | shared infra (move)       |
| `tools/builtins/file_read_tool.rs:105` | `engine::file_cache::CacheStatus`            | shared infra (move)       |
| `tools/executor.rs:7`                  | `engine::query_engine::EngineEvent`          | event type (defer)        |
| `tools/builtins/agent_tool.rs:6`       | `engine::query_engine::QueryEngine`          | orchestrator-tool (defer) |
| `tools/builtins/evolve_tool.rs`        | `engine::evolution::EvolutionEngine`         | orchestrator-tool (defer) |

## Decision

Create a leaf module `baoclaw-core/src/infra/` holding infrastructure types needed by
both `tools` and `engine`. Both domains may depend on `infra`; nothing in `infra`
depends on either. This follows the Strangler Fig convention: old paths keep working
via re-exports during the transition.

## Phase 1 — Move self-contained infra files (this change)

1. `git mv engine/file_cache.rs` and `engine/tool_result_store.rs` to
   `src/infra/`. Both are std-only and have no crate dependencies.
2. Create `src/infra/mod.rs` exposing `file_cache`, `tool_result_store`,
   `sandbox_config`.
3. In `engine/mod.rs`, replace `pub mod file_cache;` / `pub mod tool_result_store;`
   with `pub use crate::infra::{file_cache, tool_result_store};` so every existing
   `crate::engine::file_cache::…` path (used by `query_engine.rs`, `warmup.rs`,
   `main.rs`) keeps compiling unchanged.
4. Update `tools` to import from `crate::infra::…` directly (trait_def,
   file_read_tool).

## Phase 2 — Move sandbox config types (this change)

1. Create `src/infra/sandbox_config.rs` containing `SandboxBackend`,
   `SandboxConfig`, and its `impl Default` (moved verbatim from
   `engine/sandbox_legacy.rs:8-77`).
2. Keep the behavioral `impl SandboxConfig` block (`auto_detect`,
   `build_command_args`, bwrap/docker arg builders) in `sandbox_legacy.rs` — Rust
   permits split inherent impls across modules of one crate.
3. `sandbox_legacy.rs` re-exports the types
   (`pub use crate::infra::sandbox_config::{SandboxBackend, SandboxConfig};`) so
   `engine/sandbox/*` and `main.rs` keep compiling.
4. Update `bash_tool.rs` (import at line 7 plus inline
   `crate::engine::sandbox::SandboxBackend` references) to use
   `crate::infra::sandbox_config`.

## Phase 3 — EngineEvent relocation (DEFERRED)

`EngineEvent` (query_engine.rs:78) references `QueryResult` and `EngineError`,
which live inside the 4600-line `query_engine.rs`. Relocating the event enum means
relocating those too, or introducing a tool-level event enum plus channel retyping
across `executor.rs` and `streaming_executor.rs`. Too invasive for a mechanical
pass; deferred to a dedicated change.

## Phase 4 — Orchestrator-tool inversion (DEFERRED)

`agent_tool` constructs `QueryEngine` directly and `evolve_tool` drives
`EvolutionEngine`. The clean fix is dependency inversion: define a
`SubAgentFactory` trait in `tools`, implement it in `engine`, inject via
`ToolContext`. This changes construction wiring in `main.rs` and the tool registry
and deserves its own review cycle. Deferred.

## Expected outcome

- `tools → engine` edges drop from 6 to 3 (all three documented deferrals).
- New dependency rule: `engine → infra ← tools`; `infra` depends on nothing internal.
- No public behavior change; all existing import paths keep working via re-exports.

## Verification

1. `cargo check -p baoclaw-core` — clean compile.
2. `cargo test -p baoclaw-core --lib` — unit tests pass.
3. Re-run the ast-sql cross-domain matrix — confirm edge reduction.

## Plan Application / Deviation Notes

**Applied:** 2026-08-23. Phases 1–2 implemented as planned; no deviations from the
planned moves themselves.

### Additional fixes made during implementation

1. **Duplicate module inclusion removed.** `sandbox_legacy.rs` was included twice
   (as `engine::sandbox_legacy` in `engine/mod.rs:30` AND via
   `#[path = "../sandbox_legacy.rs"]` in `engine/sandbox/mod.rs:17`). Harmless while
   each copy defined its own types; after moving the types to `infra`, both copies
   defined impls on the _same_ type → E0592 duplicate definitions. Fixed by deleting
   the unused `pub mod sandbox_legacy;` declaration (grep confirmed no code used
   that path).
2. **Binary crate root needed its own `mod infra;`.** `main.rs` is a separate crate
   root from `lib.rs`; added `mod infra;` there too.
3. **Pre-existing test deadlock fixed** (`engine/streaming_executor.rs`):
   `test_heartbeat` and `test_stream_writer_reader` hung forever because
   `StreamReader::collect()` loops until the channel closes, but the tests never
   dropped `writer`. Fix: `drop(writer)` before `collect()`.
4. **Pre-existing exit-code bug fixed** (`engine/streaming_executor.rs:run_command`):
   `let _ = child.wait().await; Ok(())` ignored the child's exit status, so failing
   commands reported success — `test_streaming_error` failed on unmodified HEAD.
   Fix: propagate non-zero exit as `Err`.
5. **Pre-existing truncation stall fixed** (`engine/streaming_executor.rs:run_command`,
   found during diff re-review): when output exceeded `max_output_bytes` the read
   loop broke without killing the child, which could block on a full stdout pipe and
   stall `wait()` until the 300 s execution timeout. Fix: `child.start_kill()` on
   truncation; the killed run is still reported as success (truncation is not an
   error). Regression test added:
   `test_streaming_truncation_kills_child`.

### Discovered additional `tools → engine` edges (not in original matrix)

The AST text-based scan missed multiline/inline references. Full grep found:

- `tools/builtins/bash_tool.rs:113` — inline `crate::engine::security::check_dangerous_command`
  (shared-infra candidate; moving a function has more call-site impact than moving
  types — left for a follow-up)
- `tools/builtins/spec_tool.rs:4` — multiline import of `engine::spec_engine`
  (orchestrator-tool category, same bucket as Phase 4)

### Final state (verified)

- `cargo check -p baoclaw-core`: clean.
- `cargo test -p baoclaw-core --lib`: 1133 passed, 3 failed — all failures
  (`git_integration`, `session_persistence`, `template::engine`; one
  `git_integration` case is flaky across runs) reproduce on unmodified HEAD
  (verified in a clean worktree); pre-existing, unrelated to this change.
- ast-sql re-scan: `tools → engine` use-edge count 6 → 3 (exactly the documented
  Phase 3/4 deferrals). New edges are downward-only: `tools → infra` (3),
  `engine → infra` (3). `infra` imports nothing from the crate (true leaf).

### Deferred follow-ups

- Phase 3: relocate `EngineEvent` (+ `QueryResult`, `EngineError`) out of
  `query_engine.rs`.
- Phase 4: `SubAgentFactory` trait inversion for `agent_tool`/`evolve_tool`;
  same treatment eventually for `spec_tool`.
- Move `check_dangerous_command` into `infra` (or `permissions`).
- Investigate the 4 pre-existing test failures in `git_integration`,
  `session_persistence`, `template::engine`.
- `streaming_executor.rs`: orphaned-child hazard on execution timeout —
  `tokio::time::timeout` drops the `run_command` future without killing the
  spawned child (`kill_on_drop` defaults to false), leaving it running.
  Fix candidate: `Command::new(...).kill_on_drop(true)` plus killing stderr
  reads in the same select loop. Found during red-team re-review; pre-existing,
  zero production callers today (module is test-only so far).
- `streaming_executor.rs` tests assume Unix (`/bin/sh`, `yes`) — consistent
  with existing tests in the file; gate with `#[cfg(unix)]` if Windows CI is
  ever added.

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol                 | As-Built Symbol / File                                      | Status       | Notes                                                                                 |
| ------------------------------ | ----------------------------------------------------------- | ------------ | ------------------------------------------------------------------------------------- |
| `engine/streaming_executor.rs` | Deleted / `HeadlessEngineKit`                               | `SUPERSEDED` | Unwired module deleted in commit `8c0f342`; execution unified via `HeadlessEngineKit` |
| `SubAgentFactory`              | `HeadlessEngineKit` in `baoclaw-core/src/engine/kit.rs:105` | `SUPERSEDED` | Subagent execution inverted via `HeadlessEngineKit` rather than factory trait         |

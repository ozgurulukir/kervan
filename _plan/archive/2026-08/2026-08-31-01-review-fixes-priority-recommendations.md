# Plan 01: Priority Review Fixes — Permission Safety, Web Auth & IPC Integrity

- **ID:** `2026-08-31-01`
- **Date:** `2026-08-31`
- **Area:** Security, IPC, Tools, Web, Architecture
- **Priority:** P0 (Tasks 1–2) → P1 (Tasks 3–4) → P2 (Task 5)
- **Estimated Effort:** 3–5 Days
- **Source:** Full codebase review 2026-08-31 (baseline green: `tsc --noEmit` pass, `cargo check --all-targets` pass)

---

## 1. Goal

Remediate the high-severity findings from the 2026-08-31 codebase review in priority order:

1. Make the tool permission system **fail closed** so `Ask`-default tools (Bash, FileWrite, FileEdit, WebFetch, Memory, …) can no longer run without confirmation — then wire the real interactive confirmation flow.
2. Make the Web UI **localhost-only by default** and **token-authenticated** (currently binds all interfaces, zero auth).
3. Stop the IPC permission handlers from **returning success for no-ops** (grants are silently dropped).
4. **Consolidate** the duplicated permission systems and remove `#![allow(dead_code)]` which masks dead code.
5. Migrate remaining **sync I/O to async** on hot paths and split the two god files (`main.rs` 4,293 LOC, `cli.ts` 5,749 LOC).

---

## 2. Scope

### P0 — Security (do first)

**Task 1: Fail-closed `Ask` + wire interactive confirmation**

- `baoclaw-core/src/tools/executor.rs:53` `execute_tool()`: today only `Deny` is honored (lines 74–82); `Ask` (the trait default, `tools/trait_def.rs:115`) silently executes.
- **1a. Immediate fail-closed:** if `check_permissions()` returns `Ask` and no confirmation channel is active (daemon mode, no waiting `PermissionGate`): deny the call with an explicit reason (`"confirmation required; interactive channel not available"`) for any tool where `is_read_only() == false`. Read-only tools with `Ask` may proceed (log at warn).
- **1b. Wire the real flow:** route production execution through `execute_tool_with_permission()` (`executor.rs:131`), which emits `EngineEvent::PermissionRequest` and awaits `PermissionGate` (existing 5-min timeout). The IPC `PermissionResponse` handler (`main.rs:627`) and CLI prompt (`ts-ipc/cli.ts:1927`) become reachable; the Web UI and channel gateways (Telegram/Feishu/WhatsApp) get an approve/deny surface (out of scope for 1b — they fall back to 1a until wired).
- **1c. Docs:** update `docs/PERMISSIONS.md` so it matches actual behavior.

**Task 2: Web server localhost + token auth**

- `baoclaw-web/src/server.ts:421`: `server.listen(port)` binds `::` (LAN-reachable), no auth on the WebSocket that drives the daemon.
- **2a.** `server.listen(port, host)` with `host` defaulting to `127.0.0.1`; add `--host`/`--bind` CLI flag for explicit opt-in.
- **2b.** Per-launch shared token: generated when the daemon/web starts (or read from `~/.baoclaw/config.json` `web.token`); required in the WS handshake (query param or `Sec-WebSocket-Protocol`); reject with `401`/close on mismatch (constant-time compare). Print the full URL (with token) once at startup for the user to copy.
- **2c.** Docs: update `docs/` web runbook with the new flag and token behavior.

### P1 — Correctness & Architecture

**Task 3: IPC permission handlers — real state or honest errors**

- `main.rs:2663–2695` (`PermissionGrant`/`PermissionRevoke`): mutates a **fresh throwaway** `RuleBasedPermissionGate` and drops it, then replies `success: true`.
- `main.rs:2705–2724` (`PermissionsAddRule`/`PermissionsRemoveRule`/`PermissionsSetMode`): mutate nothing, reply `"Rule added (runtime)"`.
- **3a (recommended):** store the live gate/manager in `SharedState`; handlers mutate the live instance; persist rules to config so grants survive restart.
- **3b (minimum, if 3a slips):** remove the commands or return `success: false` with `"not supported yet"` — never fake success. CLI `/permission grant` and `/permissions` must reflect real state.

**Task 4: Permission module consolidation + dead-code cleanup**

- Two systems coexist: `permissions/{gate,manager}` (canonical per module docs) and `engine/permission_gate` (`RuleBasedPermissionGate`); the "canonical" `PermissionManager` is only used by dead code.
- **4a.** Pick one (recommend `permissions/`); make `engine/permission_gate` a re-export shim with `#[deprecated(note = "use permissions::gate")]`; update all call sites; delete the shim in a follow-up commit.
- **4b.** Remove `#![allow(dead_code)]` from `main.rs:1`; fix (or deliberately scope) the warnings it masks.
- **4c.** Fold in any dead permission code exposed by 4b (incl. orphaned `execute_tool_with_permission` callers — now made live by Task 1).

### P2 — Performance & Maintainability

**Task 5: Async I/O migration + god-file splits**

- **5a.** Replace sync `std::fs` on async paths with `tokio::fs` / `spawn_blocking`:
  - `tools/grep_tool.rs:210` (hot path — highest priority),
  - `config.rs`, `cron.rs`, `mcp/oauth.rs`, `api_builder.rs`, `projects.rs`, `file_cache.rs`,
  - re-verify June-audit C3 (I/O under lock in `memory/store.rs`) and fix if still present.
- **5b.** `query_engine.rs:1080`: stop deep-cloning full message history per run — share via `Arc` across the loop (entry-point clone is the remaining C2 leak).
- **5c.** Split `main.rs` (4,293 LOC) into `src/ipc/handlers/*.rs` modules (session, permission, config, gateway, project, …); keep the public IPC contract byte-identical.
- **5d.** Split `ts-ipc/cli.ts` (5,749 LOC) into per-command handler modules under `ts-ipc/commands/`.
- **5e.** Make the XDG_RUNTIME_DIR socket path (`fixed_socket_path()`) the **required** path — no `std::env::temp_dir()` fallback (symlink-attack surface on multi-user machines).
- **5f. Hygiene:** commit/`.gitignore` `.nova/`, `.code-tandem/`, `.rubik/` and untracked `_plan/` files; bump stale deps (rusqlite 0.31→0.36, clap).

---

## 3. Technical Implementation Details

### Task 1a — fail-closed branch in `execute_tool` (`tools/executor.rs`)

```rust
// after tool.check_permissions(&ctx) ...
PermissionResult::Ask => {
    if tool.is_read_only() {
        tracing::warn!(tool = tool.name(), "Ask on read-only tool; proceeding");
    } else {
        // 1b: if a confirmation channel is live, route through
        // execute_tool_with_permission instead of denying.
        return ToolOutcome::Denied(
            "confirmation required; interactive permission channel not available".into(),
        );
    }
}
```

### Task 1b — production path uses the gate

```rust
// query_loop / query_engine tool-execution site:
let result = execute_tool_with_permission(
    &tool, &args, &ctx,
    &permission_gate,      // shared PermissionGate (tokio Mutex) in SharedState
    &event_tx,             // EngineEvent::PermissionRequest sink
).await;
```

`PermissionGate::request(tool, target)` → sends `EngineEvent::PermissionRequest { id, tool, target }`, awaits `oneshot::Receiver<Decision>` with the existing 5-min timeout → timeout = `Deny` (fail closed). CLI/IPC `PermissionResponse` resolves the oneshot by `id`.

### Task 2 — web server

```ts
// baoclaw-web/src/server.ts
const HOST = process.env.BAOCLAW_WEB_HOST ?? "127.0.0.1";
server.listen(port, HOST, () => {
  /* … */
});

// WS upgrade:
const token = url.searchParams.get("token");
if (!token || !timingSafeEqual(token, expectedToken)) {
  res.writeHead(401);
  res.end("unauthorized");
  return;
}
```

Token source: `web.token` from config if set, else `crypto.randomBytes(16).toString("hex")` per launch; startup log prints `http://127.0.0.1:{port}/?token={token}`.

### Task 3 — live gate in `SharedState`

```rust
// shared_state / main.rs
pub struct SharedState { /* … */
    pub permission_gate: Arc<RwLock<PermissionManager>>, // was: constructed per-handler
}

// PermissionGrant handler:
let mut gate = state.permission_gate.write().await;
gate.add_rule(rule);              // mutates the LIVE instance
gate.persist(&config_path)?;      // survives restart
Ok(IpcResponse { success: true, .. })
```

### Task 4 — shim + deprecation

```rust
// engine/permission_gate.rs (becomes a thin shim)
#[deprecated(note = "use crate::permissions::gate::RuleBasedPermissionGate")]
pub use crate::permissions::gate::*;
```

Then `grep -R "engine::permission_gate"` → update call sites → delete shim in the follow-up.

### Task 5 — I/O + splits

- `grep_tool.rs:210`: `std::fs::read_dir` → `tokio::fs::read_dir` (or wrap in `spawn_blocking` if a single blocking walk is cheaper); benchmark before/after on a 100k-file tree.
- `main.rs` → `src/ipc/handlers/{session,permission,config,gateway,project,web}.rs`; `main.rs` keeps only wiring + dispatch match.
- `cli.ts` → `ts-ipc/commands/{permission,permissions,session,web,gateway}.ts`; `cli.ts` keeps arg parsing + command routing.

---

## 4. Verification & Testing

- **Task 1:**
  - New integration test: daemon mode, non-read-only tool with default `Ask` → call is **denied** with the confirmation message (pre-fix this test fails — good regression anchor).
  - New test: interactive mode, gate wired, CLI sends `PermissionResponse(Allow)` → tool executes; `Deny`/timeout → denied.
  - PBT: property "any non-read-only tool outcome ∈ {Allowed-after-explicit-grant, Denied}" — never `Allowed` with no grant.
- **Task 2:**
  - `vitest`: token valid/missing/mismatch cases (401); `--host 0.0.0.0` opt-in works.
  - Manual E2E: second machine on LAN attempts WS → refused (proves loopback default).
- **Task 3:** after grant via CLI, restart daemon → rule still present (persistence test); `/permissions` output matches live gate state.
- **Task 4:** `cargo clippy --all-targets` with `-D warnings` (existing CI policy) — passes **without** `#![allow(dead_code)]`; `docs/PERMISSIONS.md` reviewed against code.
- **Task 5:** grep benchmark (5a); full suite `cargo test --workspace` + `tsc --noEmit` + web `vitest` green; IPC contract snapshot test unchanged across the `main.rs` split.
- **Gate:** CI (clippy `-D warnings`, rust test matrix, TS typecheck) must be green before each task merges.

---

## 5. Risks & Mitigation

| Risk                                                                                   | Impact                                          | Mitigation                                                                                                                                                                       |
| -------------------------------------------------------------------------------------- | ----------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Task 1a changes behavior: tools that "just worked" (via implicit `Ask`) now get denied | Confusing UX regression in interactive sessions | Read-only tools unaffected; 1b ships the real prompt in the same milestone; add temporary `permissions.auto_approve = "read_only"` (default) / `all` (escape hatch, warn on use) |
| Task 2 breaks existing LAN/webhook users of the web UI                                 | Deploy breakage                                 | `--host` opt-in flag + documented in runbook before release; token printed once at startup (no silent break)                                                                     |
| Task 3a persistence introduces a new config schema                                     | Backward-incompat on upgrade                    | Additive key under existing config; versioned migration already exists in `config.rs`                                                                                            |
| Task 5c/5d large mechanical refactors touch the IPC dispatch core                      | Subtle dispatch regression                      | Keep public IPC contract byte-identical + snapshot test; do the split in two commits (extract-then-clean); full test matrix each commit                                          |
| Scope creep (gateway permission surfaces in 1b)                                        | Schedule slip                                   | Gateways stay on 1a fail-closed path; web/gateway approve-deny UI is a separate follow-up plan                                                                                   |

---

## 6. Execution Order & Definition of Done

| #   | Task                                                 | Branch                              | DoD                                                                     |
| --- | ---------------------------------------------------- | ----------------------------------- | ----------------------------------------------------------------------- |
| 1a  | Fail-closed `Ask`                                    | `fix/permissions-fail-closed`       | Regression test red→green; daemon denies unconfirmed non-read-only tool |
| 1b  | Wire `execute_tool_with_permission` + CLI/IPC prompt | `feat/permissions-interactive`      | E2E: prompt appears, allow executes, deny/timeout blocks; docs updated  |
| 2   | Web localhost + token                                | `fix/web-auth`                      | LAN connection refused; token required; `--host` opt-in; vitest green   |
| 3   | Real (or honest) IPC permission handlers             | `fix/ipc-permission-handlers`       | Grant survives restart; no handler reports success for a no-op          |
| 4   | Consolidation + `dead_code` cleanup                  | `refactor/permission-consolidation` | Single permission module; clippy clean without the blanket allow        |
| 5a  | `tokio::fs` on hot paths                             | `perf/async-io`                     | Grep benchmark improved; no `std::fs` in async tool/config/cron paths   |
| 5b  | History `Arc` sharing                                | `perf/query-history`                | No full `messages.clone()` per run in `query_engine.rs`                 |
| 5c  | Split `main.rs`                                      | `refactor/ipc-handler-split`        | `main.rs` < 1,500 LOC; contract snapshot identical                      |
| 5d  | Split `cli.ts`                                       | `refactor/cli-split`                | `cli.ts` < 1,500 LOC; `tsc --noEmit` + existing CLI tests green         |
| 5e  | Required XDG socket path                             | `fix/socket-path`                   | No `temp_dir()` fallback; multi-user symlink scenario test              |
| 5f  | Hygiene (gitignore, deps, `_plan/` commit)           | `chore/hygiene`                     | Clean `git status`; deps bumped with green suite                        |

**Milestones:** M1 = Tasks 1a+2 (ship first — closes both P0 exposures). M2 = Tasks 1b+3+4. M3 = Task 5 (batchable). Each milestone lands behind the existing CI gates and gets a version bump per the release-discipline plan.

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol      | As-Built Symbol / File                    | Status       | Notes                                                                              |
| ------------------- | ----------------------------------------- | ------------ | ---------------------------------------------------------------------------------- |
| `mcp/oauth.rs`      | `baoclaw-core/src/mcp/http.rs`            | `DEFERRED`   | OAuth flow deferred; static bearer tokens supported in `mcp/http.rs`               |
| `/permission grant` | `baoclaw-core/src/permissions/manager.rs` | `SUPERSEDED` | Static CLI command replaced by dynamic permission rule persistence and ConsentGate |
| `/permissions`      | `baoclaw-core/src/permissions/gate.rs`    | `SUPERSEDED` | Replaced by live tool permission checks in manager and distributed gate            |

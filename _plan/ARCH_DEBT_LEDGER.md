# Architecture Debt Ledger & 2026-08/09 Plan Series Reconciliation

> **Scope**: Classification and reconciliation of the 2026-08 and 2026-09 architecture evolution plans, resolving raw gap ambiguities into verified categories (RENAMED, SUPERSEDED, ARTIFACT, IMPLEMENTED, DEFERRED).
> **Target Date**: 2026-10-14
> **Status**: Completed
> **Reference**: GitHub Issue #118

---

## 1. Executive Summary

During the repository-wide plan audit, the 2026-08 and 2026-09 architecture series (covering tools/engine cycle breaking, IPC client consolidation, monolith refactoring, panic hardening, CLI modularization, IPC contract schema/type safety, god-files decomposition, async I/O migration, and cross-platform packaging) showed partial implementation markers due to raw gap extractions.

This ledger resolves every raw gap in the series:

1. **False Positives & Artifacts**: Distinguishes audit tool artifacts (e.g. `shared_client.rs` directory-vs-file confusion, `EXDEV` errno constant, `docs/release.md` case difference).
2. **Renames & Supercessions**: Formally documents architecture shifts (e.g. `streaming_executor.rs` pruned in favor of `HeadlessEngineKit`; gateway IPC clients unified into `baoclaw-ipc` SSOT; single-tool unifications).
3. **Quick Wins Implemented**: Enforces bidirectional IPC contract schema parity in `baoclaw-core/tests/ipc_schema_parity.rs` alongside `ts-ipc/protocol.test.ts` (123 methods synchronized).
4. **Prioritized Debt Ledger**: Catalogs and prioritizes real long-term engineering debts with effort estimates (S/M/L) and dependency order.

---

## 2. Plan-by-Plan Classification Matrix

| Plan ID         | Plan Title                      | Planned Symbol / File                     | As-Built Symbol / File                      | Status        | Classification & Evidence                                                                                                                                                                                                                  |
| --------------- | ------------------------------- | ----------------------------------------- | ------------------------------------------- | ------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `2026-08-23`    | Break Tools/Engine Cycle        | `File: engine/streaming_executor.rs`      | Deleted / `HeadlessEngineKit`               | `SUPERSEDED`  | Dead code pruned in commit `8c0f342`; execution inverted via `baoclaw-core/src/engine/kit.rs:105`                                                                                                                                          |
| `2026-08-23`    | Break Tools/Engine Cycle        | `Symbol: SubAgentFactory`                 | `HeadlessEngineKit` in `kit.rs:105`         | `SUPERSEDED`  | Sub-agent construction uses `HeadlessEngineKit` and `query_loop.rs`                                                                                                                                                                        |
| `2026-08-26`    | IPC Client Consolidation        | `File: baoclaw-feishu/src/ipcClient.ts`   | `ts-ipc/client.ts`                          | `SUPERSEDED`  | Gateway-local IPC clients consolidated into `baoclaw-ipc` SSOT consumed by `gateways/feishu/`                                                                                                                                              |
| `2026-08-26`    | IPC Client Consolidation        | `File: baoclaw-whatsapp/src/ipcClient.ts` | `ts-ipc/client.ts`                          | `SUPERSEDED`  | Gateway-local IPC clients consolidated into `baoclaw-ipc` SSOT consumed by `gateways/whatsapp/`                                                                                                                                            |
| `2026-08-26`    | Versioning & Release Discipline | `File: docs/release.md`                   | `docs/RELEASE.md`                           | `ARTIFACT`    | Case mismatch in audit extraction; canonical guide is `docs/RELEASE.md`                                                                                                                                                                    |
| `2026-08-28-06` | Monolith Refactoring            | `File: src/cli/args.ts`                   | `ts-ipc/cli/commands/`                      | `SUPERSEDED`  | Monolithic CLI args decomposed into modular commands and `ts-ipc/cli/registry.ts`                                                                                                                                                          |
| `2026-08-28-06` | Monolith Refactoring            | `Symbol: RequestHandler`                  | `src/shared_client/` (`scm_*`)              | `SUPERSEDED`  | Monolithic handler split into per-domain functions in `shared_client/` submodules                                                                                                                                                          |
| `2026-08-28-07` | Cross-Platform Packaging        | `File: baoclaw-core/src/cli.rs`           | `src/main.rs` & `ts-ipc/cli.ts`             | `SUPERSEDED`  | CLI entrypoints consolidated into Rust daemon binary and TypeScript CLI; release documented in `docs/RELEASE.md`                                                                                                                           |
| `2026-08-28-09` | Session Isolation & Lifecycle   | `Symbol: SessionKey`                      | `session_id: String` & `RegistryEntry`      | `RENAMED`     | Session identifiers typed as String `session_id` and indexed in `baoclaw-core/src/engine/session_persistence.rs:140`                                                                                                                       |
| `2026-08-31-01` | Review Fixes Priority           | `File: mcp/oauth.rs`                      | `baoclaw-core/src/mcp/http.rs`              | `DEFERRED`    | OAuth flow deferred; static bearer tokens supported in `mcp/http.rs`                                                                                                                                                                       |
| `2026-08-31-01` | Review Fixes Priority           | `Command: /permission grant`              | `baoclaw-core/src/permissions/manager.rs`   | `SUPERSEDED`  | CLI permission grant command superseded by live permission gate & ConsentGate                                                                                                                                                              |
| `2026-08-31-01` | Review Fixes Priority           | `Command: /permissions`                   | `baoclaw-core/src/permissions/gate.rs`      | `SUPERSEDED`  | Fake permission list command replaced by live tool permission rules                                                                                                                                                                        |
| `2026-09-11-01` | Panic Hardening & Errors        | `Symbol: PermissionError`                 | `DistributedConsentError` / `ToolError`     | `RENAMED`     | Consent denials typed as `DistributedConsentError` in `permissions/distributed_gate.rs:59`; tool failures use `ToolError` variants in `tools/trait_def.rs:243` (no `PermissionDenied` variant exists — the planned name was never adopted) |
| `2026-09-11-02` | CLI Modularization              | `Command: /permissions`                   | `ts-ipc/cli/commands/`                      | `SUPERSEDED`  | Permission management handled via config and ConsentGate                                                                                                                                                                                   |
| `2026-09-11-03` | IPC Contract Schema Safety      | `File: baoclaw-core/src/shared_client.rs` | `baoclaw-core/src/shared_client/`           | `ARTIFACT`    | Audit confused module directory `shared_client/` with a single file                                                                                                                                                                        |
| `2026-09-11-03` | IPC Contract Schema Safety      | `File: tests/ipc_schema_parity.rs`        | `baoclaw-core/tests/ipc_schema_parity.rs`   | `IMPLEMENTED` | Hermetic Rust parity test implemented, asserting bidirectional sync with `ts-ipc/protocol.ts`                                                                                                                                              |
| `2026-09-11-03` | IPC Contract Schema Safety      | `Symbol: IpcContract`                     | `ALL_IPC_METHODS` & `ClientMethod`          | `RENAMED`     | Implemented in `ts-ipc/protocol.ts:15` and `baoclaw-core/src/ipc/router.rs:20`                                                                                                                                                             |
| `2026-09-11-04` | God-Files Decomposition         | `File: baoclaw-core/src/shared_client.rs` | `baoclaw-core/src/shared_client/`           | `ARTIFACT`    | Module directory `shared_client/mod.rs`                                                                                                                                                                                                    |
| `2026-09-11-04` | God-Files Decomposition         | `Symbol: RequestHandler`                  | `scm_*` in `src/shared_client/`             | `SUPERSEDED`  | Decomposed across `catalog.rs`, `mesh.rs`, `session.rs`, `system.rs`, etc.                                                                                                                                                                 |
| `2026-09-11-06` | Async I/O & Concurrency         | `Symbol: SessionPersistence`              | `SessionRegistryIndex` & `PersistedSession` | `RENAMED`     | Implemented in `baoclaw-core/src/engine/session_persistence.rs:153,187`                                                                                                                                                                    |
| `2026-09-11-06` | Async I/O & Concurrency         | `Symbol: EXDEV`                           | libc errno `EXDEV`                          | `ARTIFACT`    | Standard libc errno constant for cross-device atomic rename fallback                                                                                                                                                                       |

---

## 3. Prioritized Architecture Debt Ledger

The remaining real debts identified across the architecture series are ledgered below with effort, priority, and dependency ordering:

### Debt 1: Systematic `.unwrap()` / `.expect()` Audit in Legacy Engine Paths

- **Priority**: P2 (Reliability)
- **Effort**: M (2-3 days)
- **Scope**: Replace remaining unwraps in non-critical legacy parsing loops with `?` or explicit error conversions.
- **Dependencies**: None.
- **Status**: Tracked for routine reliability maintenance.

### Debt 2: MCP Dynamic OAuth2 Token Refresh Flow (`mcp/oauth.rs`)

- **Priority**: P3 (Feature Enhancement)
- **Effort**: M (3-4 days)
- **Scope**: Implement dynamic OAuth2 Authorization Code / Refresh Token grant flow for HTTP MCP servers; currently static bearer tokens (`Authorization: Bearer <token>`) provide 100% of required functionality.
- **Dependencies**: External identity provider requirements.
- **Status**: Deferred to enterprise authentication milestone.

### Debt 3: Windows Native Named Pipe Daemon IPC Transport

- **Priority**: P3 (Portability)
- **Effort**: L (1 week)
- **Scope**: Implement Windows named pipes (`\\.\pipe\baoclaw.sock`) in `baoclaw-core/src/ipc/` to support running the daemon natively on Windows without WSL2.
- **Dependencies**: `tokio::net::windows::named_pipe`.
- **Status**: Documented as unsupported in `docs/RELEASE.md` ("daemon IPC requires Unix transport; Windows is not a supported daemon platform until named-pipe IPC is implemented").

### Debt 4: Deprecated TUI Components Cleanup

- **Priority**: P3 (Hygiene)
- **Effort**: S (0.5 day)
- **Scope**: Clean up stale references to unbuilt components (`ShortcutBar.tsx`, `SearchOverlay.tsx`, `ModelSelector.tsx`) in the active TUI v2 plan (`_plan/2026-06-04-tui-v2.md`).
- **Dependencies**: None.
- **Status**: Open hygiene item; the TUI remains part of `baoclaw-ipc` (`ts-ipc/tui/`), so the plan is not archived.

---

## 4. Definition of Done & Verification

- Every raw gap in the 2026-08/09 architecture series resolves to a verified classification (RENAMED, SUPERSEDED, ARTIFACT, IMPLEMENTED, or DEFERRED).
- Bidirectional IPC schema parity is verified in both Rust CI (`cargo test --test ipc_schema_parity`) and TypeScript CI (`npm run test` in `ts-ipc/protocol.test.ts`).
- Master audit report ambiguities are eliminated.

# Plan 10: Causality Graph and Time-Travel Remote Surfaces (IPC, Gateway SDK & CatalogTool)

> **Scope**: Expose the catalog causality graph (`why`) and deterministic time-travel replay (`history`, `--at <spec>`)
> across all remote and client interfaces: Daemon JSON-RPC IPC, TypeScript Gateway SDK, cross-platform slash commands,
> and the autonomous `CatalogTool` agent interface.
> **Target Date**: 2026-10-06
> **Status**: Completed
> **Depends on**: [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md), [Plan 07: Resumable Event Watch](2026-10-04-freshness-evolution-07-resumable-event-watch.md)
> **Blocks**: none

---

## 1. Executive Summary

Plan 08 implemented W3C PROV causality graph modeling, root-cause backward invalidation traversal (`why`), and deterministic time-travel state reconstruction (`state_at`, `state_at_seq`, `state_at_timestamp`) within the Rust core and `bao-team` CLI.

However, remote chat gateways (Telegram, Feishu, Web, WhatsApp) and autonomous headless agents currently lack direct access to these capabilities. Today, a user in Telegram or Feishu cannot ask `/catalog why <urn>`, and an autonomous sub-agent running `CatalogTool` cannot self-diagnose why an input deliverable is stale.

This plan exposes these capabilities across all remote interfaces:

1. **Daemon JSON-RPC IPC Protocol**: Implements `catalogHistory` and `catalogWhy` RPC methods with full `--at <seq|timestamp>` time-travel support.
2. **Gateway SDK & Slash Commands**: Adds `/catalog history <urn|path> [--at <spec>]` and `/catalog why <urn|path> [--at <spec>]` with formatted cards, sequence badges, and causation IDs.
3. **Autonomous `CatalogTool`**: Expands `CatalogTool` actions with `"history"` and `"why"` (`is_read_only = true`), enabling agents to query artifact ancestry and staleness reasons.

---

## 2. Goals and Non-goals

### Goals

1. **Protocol Parity**: Add `catalogHistory` and `catalogWhy` to Rust daemon IPC router and TypeScript `ts-ipc` client protocol.
2. **Time-Travel Support in IPC**: Allow querying history and why explanations at any historical sequence or RFC 3339 timestamp via an optional `at` parameter.
3. **Cross-Platform Slash Commands**: Support `/catalog history` and `/catalog why` across Telegram, Feishu, WhatsApp, and Web gateways with platform-appropriate markdown formatting.
4. **Agent Tool Surface**: Expand `CatalogTool` with read-only `history` and `why` actions, preserving concurrency safety.
5. **Zero Mutation Safety**: Ensure all remote queries operate through `CatalogStore::history` and `CatalogStore::why` without mutating live state or SQLite databases (`SQLITE_OPEN_READ_ONLY`).

### Non-goals

- Altering the SQLite event store schema or adding mutable history editing RPCs.
- Modifying gateway polling loops or socket transport layers.
- Creating heavy graphical web visualizers (formatted text cards and structured JSON are sufficient).

---

## 3. Design Decisions & Trade-Offs

| Decision                                                                      | Alternative Rejected                                  | Why                                                                               |
| ----------------------------------------------------------------------------- | ----------------------------------------------------- | --------------------------------------------------------------------------------- |
| Reuse `CatalogStore::history` and `CatalogStore::why` directly in IPC handler | Separate standalone SQLite connection per IPC request | Single source of truth; reuses cached live state when `at` is None.               |
| Time-travel parameter `at: Option<String>` in IPC requests                    | Separate `seq` and `timestamp` fields                 | Matches CLI syntax (`--at <seq                                                    | timestamp>`), flexible and backward-compatible. |
| Mark `CatalogTool` history/why as `is_read_only: true`                        | Requiring user confirmation                           | Safe read-only inspection; non-read-only tools fail closed in headless execution. |
| Truncate long causal chains in gateways with `this.formatter.truncate`        | Sending unlimited raw output                          | Prevents hitting platform message size limits (e.g. Telegram 4096 chars).         |

---

## 4. File Structure & Target Modules

```text
baoclaw-core/
  src/ipc/
    router.rs               # Add catalogHistory and catalogWhy ClientMethod variants
  src/shared_client/
    catalog.rs              # Implement scm_catalog_history and scm_catalog_why handlers
    mod.rs                  # Route ClientMethod to handlers
  src/tools/builtins/
    catalog_tool.rs         # Add "history" and "why" actions to CatalogTool
ts-ipc/
  protocol/
    methods.ts              # Define TypeScript request/response types for catalogHistory/Why
  protocol.ts               # Register method names in IpcMethodMap
  gateway/
    commandBridge.ts        # Implement /catalog history and /catalog why slash commands
    commandBridge.test.ts   # Gateway command tests
```

---

## 5. Architecture & Data Flow

```text
       ┌────────────────────────┐         ┌────────────────────────┐
       │   Chat Gateway User    │         │  Autonomous Sub-Agent  │
       │ (Telegram/Feishu/Web)  │         │   (TeamTool Runner)    │
       └───────────┬────────────┘         └───────────┬────────────┘
                   │ /catalog why <urn>               │ CatalogTool(action: "why")
                   ▼                                  ▼
       ┌────────────────────────┐         ┌────────────────────────┐
       │  ts-ipc CommandBridge  │         │   CatalogTool (Rust)   │
       └───────────┬────────────┘         └───────────┬────────────┘
                   │ catalogWhy RPC                   │
                   ▼                                  │
       ┌──────────────────────────────────────────────┴────────────┐
       │                 BaoClaw Daemon IPC Router                 │
       │               (baoclaw-core/src/ipc/router.rs)            │
       └──────────────────────────────┬────────────────────────────┘
                                      │
                                      ▼
       ┌───────────────────────────────────────────────────────────┐
       │                        CatalogStore                       │
       │             (baoclaw-core/src/engine/catalog/)            │
       │                                                           │
       │  ├─ history(urn, max_seq) ──► CatalogEventLog (read-only) │
       │  └─ why(urn, at) ───────────► CausalityGraph (petgraph)   │
       └───────────────────────────────────────────────────────────┘
```

---

## 6. API & Protocol Specifications

### 6.1 Daemon JSON-RPC IPC

#### Method: `catalogHistory`

- **Request Parameters**:
  ```json
  {
    "urn_or_path": "urn:baoclaw:artifact:proj:report",
    "at": "42",
    "limit": 50
  }
  ```
- **Response Result**:
  ```json
  {
    "urn": "urn:baoclaw:artifact:proj:report",
    "count": 3,
    "events": [
      {
        "seq": 40,
        "stream_id": "entry/urn:baoclaw:artifact:proj:report",
        "version": 1,
        "event_type": "EntryRecorded",
        "recorded_at": "2026-10-04T12:00:00Z",
        "causation_id": "run-101",
        "summary": "Recorded version 1 (hash: abc1234, inputs: 1)",
        "details": {}
      }
    ]
  }
  ```

#### Method: `catalogWhy`

- **Request Parameters**:
  ```json
  {
    "urn_or_path": "urn:baoclaw:artifact:proj:report",
    "at": null
  }
  ```
- **Response Result**:
  ```json
  {
    "target_urn": "urn:baoclaw:artifact:proj:report",
    "is_stale": true,
    "root_cause": "urn:baoclaw:artifact:proj:spec (Spec modified)",
    "root_seq": 38,
    "root_causation_id": "run-mod-42",
    "chain": [
      {
        "seq": 42,
        "node": "urn:baoclaw:artifact:proj:spec",
        "relation": "wasInvalidatedBy",
        "description": "Upstream spec changed",
        "causation_id": "run-mod-42"
      }
    ],
    "notes": []
  }
  ```

---

### 6.2 Gateway Slash Commands

- `/catalog history <urn_or_path> [--at <spec>]`
  - Output: Formatted card listing chronological events with sequence badges (`[seq  42]`), timestamps, causation IDs, and summaries.
- `/catalog why <urn_or_path> [--at <spec>]`
  - Output: Staleness status badge (🔴 STALE / 🟢 FRESH), causal dependency chain (`leaf -> root`) with indentations, sequence tags, and root cause explanation.

---

### 6.3 `CatalogTool` Schema Extension

Input schema additions:

```json
{
  "action": {
    "type": "string",
    "enum": ["search", "get", "list", "status", "freshness", "history", "why"]
  },
  "at": {
    "type": "string",
    "description": "Optional sequence number or RFC 3339 timestamp for historical time-travel analysis"
  }
}
```

---

## 7. Failure Modes & Mitigation Matrix

| Failure Mode                                | Expected Behavior                                   | Verification Test                         |
| ------------------------------------------- | --------------------------------------------------- | ----------------------------------------- |
| Non-existent URN in `catalogWhy`            | JSON-RPC error `-32602` with actionable message     | `test_ipc_catalog_why_unknown_urn`        |
| Malformed `at` timestamp in IPC             | Actionable parsing error explaining RFC 3339 format | `test_ipc_catalog_why_invalid_timestamp`  |
| Daemon offline in Gateway slash command     | Gateway returns friendly offline error message      | `test_gateway_catalog_why_offline`        |
| Large history output exceeding gateway size | Safely truncated with truncation indicator          | `test_gateway_catalog_history_truncation` |
| `CatalogTool` invoked in headless mode      | Automatically allowed (`is_read_only = true`)       | `test_catalog_tool_history_headless`      |

---

## 8. Implementation Tasks

- [x] **10.0 Characterization & Test Setup**:
  - Review existing IPC tests in `baoclaw-core/src/shared_client/` and gateway tests in `ts-ipc/gateway/commandBridge.test.ts`.
- [x] **10.1 Daemon IPC Router Updates**:
  - Add `ClientMethod::CatalogHistory` and `ClientMethod::CatalogWhy` in `baoclaw-core/src/ipc/router.rs`.
  - Add unit test parsing for new methods in `router.rs`.
- [x] **10.2 Shared Client Catalog Handlers**:
  - Implement `scm_catalog_history` and `scm_catalog_why` in `baoclaw-core/src/shared_client/catalog.rs`.
  - Handle URN-or-path resolution, time-travel `at` parsing, and serialization.
- [x] **10.3 TypeScript IPC Protocol Definitions**:
  - Update `ts-ipc/protocol/methods.ts` with `CatalogHistoryParams`, `CatalogHistoryResult`, `CatalogWhyParams`, `CatalogWhyResult`.
  - Update `ts-ipc/protocol.ts`.
- [x] **10.4 Gateway SDK Slash Command Bridge**:
  - Implement subcommands `history` and `why` in `ts-ipc/gateway/commandBridge.ts`.
  - Add formatted output renderers with emoji status badges and causation details.
  - Add unit tests in `ts-ipc/gateway/commandBridge.test.ts`.
- [x] **10.5 `CatalogTool` Extension for Autonomous Agents**:
  - Add `"history"` and `"why"` to `CatalogTool::input_schema()` and `prompt()`.
  - Implement dispatch in `CatalogTool::call()`.
  - Add unit tests verifying execution and read-only flags.
- [x] **10.6 End-to-End Verification & Documentation**:
  - Verify IPC round-trip between TS client and Rust daemon.
  - Update `docs/INTERNALS.md`, `docs/TEAMS.md`, and `docs/README.zh-CN.md`.
  - Update `_plan/INDEX.md`.

---

## 9. Acceptance Criteria

1. **Given** a running daemon, **when** a client sends `catalogHistory` with an artifact URN, **then** it returns the chronological history records with sequence numbers and causation IDs.
2. **Given** a stale artifact, **when** a client sends `catalogWhy`, **then** it returns the full causal invalidation chain from leaf to root.
3. **Given** an `--at <seq>` parameter, **when** `catalogWhy` runs, **then** the response reflects the state reconstructed at that sequence.
4. **Given** a Telegram, Feishu, WhatsApp, or Web gateway user, **when** typing `/catalog why <urn>`, **then** the gateway displays a formatted causal report with emojis and sequence details.
5. **Given** an autonomous agent using `CatalogTool`, **when** calling `CatalogTool(action: "why", urn: "...")`, **then** the tool succeeds without prompting interactively (`is_read_only = true`).

---

## 10. Rollout and Rollback

- **Rollout**: Additive protocol update. Older clients ignore the new methods; new clients leverage them immediately.
- **Rollback**: Revert commits; no persisted data format changes.

---

## 11. Implementation Log with Deviations

| Date       | Task                              | Done | Deviation | Rationale                                                               | Follow-up |
| ---------- | --------------------------------- | ---- | --------- | ----------------------------------------------------------------------- | --------- |
| 2026-10-05 | Plan Creation                     | Yes  | None      | Established architecture plan                                           | —         |
| 2026-10-05 | 10.1 Daemon IPC Router            | Yes  | None      | Added `catalogHistory`/`Why` `ClientMethod` variants & tests            | —         |
| 2026-10-05 | 10.2 Shared Client Catalog        | Yes  | None      | Implemented `scm_catalog_history` & `scm_catalog_why` handlers          | —         |
| 2026-10-05 | 10.3 TypeScript IPC Protocol      | Yes  | None      | Added params/results in `payloads.ts` and `ALL_IPC_METHODS` (101)       | —         |
| 2026-10-05 | 10.4 Gateway SDK Slash Commands   | Yes  | None      | Added `/catalog history` & `why` commands and tests                     | —         |
| 2026-10-05 | 10.5 CatalogTool Autonomous Agent | Yes  | None      | Added `history`/`why` actions with `read_only=true` & tests             | —         |
| 2026-10-05 | 10.6 Verification & Docs          | Yes  | None      | Full test suite passed (Rust + TS) and docs updated                     | —         |
| 2026-10-05 | Review & Audit                    | Yes  | None      | Added remote surface contract integration test and audited all surfaces | —         |

---

## 12. Definition of Done

- [x] All tasks 10.0–10.6 checked.
- [x] All unit, integration, and gateway tests passing across Rust and TypeScript.
- [x] Documentation updated and indexed in `_plan/INDEX.md`.

---

## See also

- [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md)
- [Plan 07: Resumable Event Watch](2026-10-04-freshness-evolution-07-resumable-event-watch.md)
- [Engineering Plans Index](INDEX.md)

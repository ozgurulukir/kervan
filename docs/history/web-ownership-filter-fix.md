# Web Gateway Ownership Filter — Fix Report (port of PR #70)

Branch: `fix/web-gateway-ownership-filter` (from master @ f04b96b). Status: shipped (PR opened; no deploy, no merge from here).

## Motivation

Web tabs receive **every** run's events: a shared-session daemon fans each `stream/event` notification to ALL connected IPC clients — the same cross-run pollution the telegram gateway had before PR #70. A tab streaming its own answer would also ingest every other tab's (and background runs') stream chunks, corrupting `currentText`/`thinkingText` and resetting state on foreign terminals.

Each browser tab opens its **own `IpcClient`** → its own shared-session `client_id`, so **per-connection filtering is exact**: an event belongs to a tab iff it is stamped with that connection's id.

## Consumer classification (all `gateways/web/` notification consumers)

| Consumer                                                                                                                                                               | Transport                                      | Classification                                                                                                                                                    | Action                                                 |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------ |
| `ipc.onNotification("stream/event")` → `{type:"stream"}` → browser `app.js` `case "stream"` (accumulates `currentText`/`thinkingText`/tools, resets state on `result`) | Per-tab IPC client                             | **Per-tab response stream**                                                                                                                                       | **FILTERED** (ownership gate + terminal pending guard) |
| 10× `team/*` notifications → `{type:"teamEvent"}` → DAG visualizer (`app.js` hook, `visualizer.ts` Mermaid gen)                                                        | Same per-tab IPC client                        | Fleet watcher — visualizer intentionally shows all team activity; daemon never stamps them (`events.rs` stamps only `stream/event`; events.rs:47-61 has no stamp) | **NOT filtered**                                       |
| `catalog/event` → `{type:"catalogEvent"}` → catalog freshness graph (`app.js` ~line 3331)                                                                              | Same per-tab IPC client                        | Fleet watcher — same reason (`events.rs:63-81` has no stamp); filtering would empty the graph                                                                     | **NOT filtered**                                       |
| SmartUI data channel (`dataChannel.ts` via `data` action)                                                                                                              | `fs.watch` on local files, daemon not involved | Not an event consumer                                                                                                                                             | Untouched                                              |
| `export.ts`, `origin.ts`, `visualizer.ts`                                                                                                                              | RPC/static                                     | No notification consumers                                                                                                                                         | Untouched                                              |

## Design notes

- **Files:** `gateways/web/src/streamOwnership.ts` (NEW — `isOwnStreamEvent` exact port of telegram's gate + new `mayForwardTerminalEvent` terminal guard), `streamOwnership.test.ts` (NEW — node:test suite incl. terminal-guard coverage), `server.ts` (per-connection gate wiring, `client_id` capture, `client_id_changed` handler, `pendingTurn` try/finally around submit/compact).
- **Legacy fallback:** `null` id (legacy daemon that never assigned one) = accept-all in both gates — byte-identical old behavior.
- **`client_id_changed` criticality:** web is THE project-switching client — `scm_projects_switch` reassigns the connection's id; the per-connection handler updates `ownClientId` (daemon writes the notification through the same ordered socket BEFORE the switch RPC response, so this is race-free).
- **Response path:** `rpcResult`/`submitDone` are inherently scoped — JSON-RPC responses travel only on the submitting connection — so the streaming path was the only cross-tab leak. `compact` counts as a pending turn (it can emit stream events of its own). `mayForwardTerminalEvent` additionally covers late/duplicate terminals; its correctness relies on the daemon's terminal-before-response ordering (pinned in JSDoc, see audit P2-1).

## Test evidence

- `npx tsc --noEmit` — clean (exit 0)
- `npm test` — **68/68 pass** (incl. 11 new ownership tests)
- `npm run check:js` — **3/3 passed**

**Pattern source: PR #70** (`gateways/telegram/src/streamOwnership.ts`, `gateway.ts` gate ~389 / `client_id_changed` ~749 / backstop ~819, `daemon.ts` both connect branches). Audit verdict: **APPROVE** (P0=0, P1=0, P2=3 — see `web-ownership-filter-audit-2026-10-11.md`).

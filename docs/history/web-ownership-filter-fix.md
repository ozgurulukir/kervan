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

- **Files:** `gateways/web/src/streamOwnership.ts` (NEW — `isOwnStreamEvent` exact port of telegram's gate + `mayForwardTerminalEvent` terminal guard + `createPendingTurnTracker` in-flight counter), `streamOwnership.test.ts` (NEW — node:test suite incl. terminal-guard and tracker coverage), `server.ts` (per-connection gate wiring, `client_id` capture, `client_id_changed` handler, tracker-scoped submit/compact), `public/app.js` (compact button disabled while busy).
- **Legacy fallback:** `null` id (legacy daemon that never assigned one) = accept-all in both gates — byte-identical old behavior.
- **`client_id_changed` criticality:** web is THE project-switching client — `scm_projects_switch` reassigns the connection's id; the per-connection handler updates `ownClientId` (daemon writes the notification through the same ordered socket BEFORE the switch RPC response, so this is race-free).
- **Response path:** `rpcResult`/`submitDone` are inherently scoped — JSON-RPC responses travel only on the submitting connection — so the streaming path was the only cross-tab leak. `compact` counts as a pending turn (it can emit stream events of its own). `mayForwardTerminalEvent` additionally covers late/duplicate terminals; its correctness relies on the daemon's terminal-before-response ordering (pinned in JSDoc, see audit P2-1).
- **Review round (2026-10-11):** the pending guard is a `createPendingTurnTracker` **counter**, not a boolean — the submit/compact RPC lifetimes overlap (a mid-turn compact is rejected "session busy" immediately; the SmartUI send path can fire a second submit), and a boolean cleared by the first `finally` deactivated the guard while the surviving run was still streaming, dropping its own terminal event and wedging the tab (app.js un-busies only on its own stream `result`/`error`). Regression-tested; the compact toolbar button is additionally busy-gated as defense in depth, and the guard's drop log was reworded — past the ownership gate the drop is always an own terminal with no in-flight turn, never a foreign one.

## Test evidence

- `npx tsc --noEmit` — clean (exit 0)
- `npm test` — **71/71 pass** (incl. 14 new ownership tests)
- `npm run check:js` — **3/3 passed**
- Mutation checks: inverted `isOwnStreamEvent` equality → 4 tests fail; swapped the terminal guard's `&&` → `||` → 1 test fails; boolean `end()` (`count = 0`) → the tracker wedge regression fails.

**Pattern source: PR #70** (`gateways/telegram/src/streamOwnership.ts`, `gateway.ts` gate ~389 / `client_id_changed` ~749 / backstop ~819, `daemon.ts` both connect branches). Audit verdict: **APPROVE** (P0=0, P1=0, P2=3 — see `web-ownership-filter-audit-2026-10-11.md`).

---
# Telegram Event-Routing Fix — Audit Resolution Summary

**Branch:** `fix/stream-event-routing` · **PR:** https://github.com/ozgurulukir/BaoClaw-personal/pull/70 · **Date:** 2026-10-10

## Bug
The daemon broadcast every EngineEvent of every run (telegram/web/cron/wake/team) to ALL IPC clients with no origin identifier; the telegram gateway filtered only by global `activeChatId`, so background-run chunks polluted the accumulator and foreign `result` events re-sent the mixed text (~100 duplicate/partial messages/day).

## Audit findings F1–F7 (independent adversarial audit, fresh session)

| # | Sev | Finding | Resolution | Anchors |
|---|-----|---------|------------|---------|
| F1 | P0 | Branch did not compile (E0252 dup import, E0308 ×3 stale receiver types) | Fixed — all receivers retyped to `(EngineEvent, Option<ClientId>)`; dup import removed | `shared_session.rs:93/373`, `shared_client/mod.rs:71`, `events.rs:3` |
| F2 | P0 | Telegram gateway half entirely absent | Implemented — ownership gate, resolver guards on result/error, RPC-response backstop, `client_id_changed` handler | `gateway.ts:270-273/644-647/720-724`, `daemon.ts:34/63-64/103-104`, `commands.ts:72` |
| F3 | P0 | Nothing committed, no PR | This PR (3 code commits + this docs commit) | PR #70 |
| F4 | P0 | No tests | Unit ×4 + `#[ignore]` e2e contract test | `events.rs:317/329`, `shared_session.rs:1116/1138`, `daemon_e2e_test.rs:504` |
| F5 | P1 | client_id invalidation after session switch → gateway would drop own post-switch events | `client_id_changed` notification sent via mutex-guarded writer immediately before the switch RPC response (ordered socket, race-free, one edit point covers all scm_projects_switch call sites) | `main.rs:449-465`, `gateway.ts:644-647` |
| F6 | P2 | Public untagged `broadcast()` escape hatch | Scoped `pub(crate)` + doc: untagged = background runs; clients treat untagged as not-theirs | `shared_session.rs:195-206` |
| F7 | P2 | Dead `send_engine_event` wrapper | Removed (callers use `send_engine_event_owned`) | `events.rs:36` |

## Design decision
Ownership is stamped at the two delivery points that know the submitter (broadcast pump ~`main.rs:356-366`, drain direct-write `session.rs:119/125`) as a channel tuple `(EngineEvent, Option<ClientId>)` and delivered as an additive `client_id` field on stream/event params (`events.rs:17-25`) — NOT inside EngineEvent, so wire format and the frozen TUI are untouched. `initialize` returns the client id (`main.rs:597-616`); the gateway drops foreign AND untagged events (legacy-daemon fallback: accept-all when handshake lacks the id); `processMessage` RPC-response backstop guarantees the queue can never wedge.

## Test evidence
- `cargo test -p baoclaw-core`: **1382 passed / 0 failed suites** (new unit tests included; 12 e2e `#[ignore]` per project convention; one pre-existing flaky `bao-team.rs` env-var race passes in isolation — untouched by this PR)
- `npx tsc --noEmit` (gateways/telegram): **0 errors**
- `npm test` (gateways/telegram): **38 pass / 0 fail**
---

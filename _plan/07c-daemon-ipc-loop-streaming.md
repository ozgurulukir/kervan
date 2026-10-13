# Plan 07C: Daemon IPC Control Loop & Event Streaming

> **Target:** `baoclaw-core` (`ipc/protocol.rs`, `shared_client/team.rs`, `engine/team/executor.rs`)  
> **Status:** Completed  
> **Prerequisites:** Plan 07A (`TeamTool` & `TeamExecutor` integration)

---

## 1. Objective

Upgrade team execution from a one-shot synchronous RPC into an interactive, streaming control loop.
Enable the daemon to stream wave/agent lifecycle events over the Unix socket and support human-in-the-loop checkpoints (pause, state injection, resume, abort).

---

## 2. Deliverables & Changes

### 2.1 Event Streaming Protocol (`baoclaw-core/src/ipc/protocol.rs`)

Define JSON-RPC notification methods:

- `team/started`: `{ team_id, mode, agent_count, wave_count }`
- `team/wave_started`: `{ team_id, wave_index, agent_ids }`
- `team/agent_progress`: `{ team_id, agent_id, status, current_tool, turns }`
- `team/agent_completed`: `{ team_id, agent_id, success, tokens, duration_ms }`
- `team/wave_paused`: `{ team_id, wave_index, intermediate_state, prompt }`
- `team/wave_completed`: `{ team_id, wave_index, duration_ms }`
- `team/completed`: `{ team_id, success, total_tokens, total_cost_usd, summary }`

### 2.2 Interactive Checkpoint Gate in `TeamExecutor`

- Enhance `TeamExecutor` to support an optional interactive checkpoint channel:
  - When `step_by_step` is enabled, the executor pauses at the completion of each wave.
  - Sends `team/wave_paused` event over IPC.
  - Awaits a resume signal via `tokio::sync::watch` or `oneshot`.
  - Accepts state injection requests (`SharedStateManager::set`).

### 2.3 JSON-RPC Handlers (`baoclaw-core/src/shared_client/team.rs`)

- `teamSpawnAndRun`: Combined single-call execution endpoint.
- `teamPause`: Manually pause execution after the current active node.
- `teamResume`: Resume paused team execution to proceed with the next wave.
- `teamInjectState`: Inject or override values in `SharedStateManager` while paused.
- `teamSubscribe`: Stream real-time notifications to the connected client.

---

## 3. Hermetic Tests

1. `test_ipc_team_streaming_events()`: Runs a 2-wave team and captures all emitted `team/*` notifications in sequential order.
2. `test_ipc_team_checkpoint_pause_and_resume()`: Verifies execution pauses after Wave 0, stays idle, and resumes upon receiving `teamResume`.
3. `test_ipc_team_state_injection_during_pause()`: Injects custom state during pause and verifies Wave 1 sub-agents read the injected value.

---

## 4. Verification Gate

```bash
cargo check
cargo test --bin baoclaw-core
cargo test --lib engine::team
npm run typecheck
npm test
```

---

## 5. Implementation & Review Log

- **Streaming JSON-RPC Event Protocol**: Implemented `TeamEvent` enum and JSON-RPC conversion in `engine/team/events.rs` and `ipc/events.rs`.
- **Race-free Checkpoint Gate**: Implemented `CheckpointGate` with generation counters (`pause_gen`, `resume_gen`) and `enter_pause` in `engine/team/checkpoint.rs` to guarantee zero lost wakeups if `resume` is requested before or concurrently with `wait_for_resume`.
- **Wave Checkpoints & Event Emission**: Connected `TeamExecutor` across parallel, sequence, and DAG flows, ensuring `enter_pause()` precedes `WavePaused` emission and wave boundary gating.
- **Active Team Lifecycle & Abort Wiring**: Added `ActiveTeamHandle` to `TeamManager`, and wired `abort_tx` directly through `TeamExecutor.with_abort_sender` and into DAG sub-agents so cancellation signals immediately abort running engines.
- **IPC Handlers**: Implemented `scm_team_spawn_and_run`, `scm_team_pause`, `scm_team_resume`, `scm_team_inject_state`, `scm_team_subscribe` in `shared_client/team.rs` with graceful stream task joining.
- **TypeScript Protocol Parity**: Updated `ts-ipc/protocol.ts`, `protocol.test.ts`, `methods.ts`, and `payloads.ts` with exact typings and verified 92-method parity.
- **Hermetic Tests**: Added unit tests in `checkpoint.rs`, `manager.rs`, `events.rs`, `router.rs`, and `executor.rs` covering streaming, pause/resume, early resume, abort signaling, and state injection.

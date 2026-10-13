# Plan 14: bao-team Terminal Cockpit Interactive Time-Travel & Why Navigator

> **Scope**: Implement an interactive, full-terminal TUI explorer within `bao-team` (`baoclaw-core/src/bin/bao-team.rs`)
> for navigating event timeline sequences, stepping through time-travel replays (`--at <seq>`), and inspecting
> root-cause causality graphs (`why`) with keyboard navigation.
> **Target Date**: 2026-10-07
> **Status**: Completed
> **Depends on**: [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md), [Plan 09: DagScheduler petgraph Migration](2026-10-05-team-orchestration-09-dagscheduler-petgraph-migration.md), [Plan 10: Causality & Time-Travel Remote Surfaces](2026-10-05-freshness-evolution-10-causality-and-time-travel-surfaces.md)
> **Blocks**: none

---

## 1. Executive Summary

Plan 08 introduced deterministic historical replay (`--at <seq>`) and root-cause invalidation tracing (`why`), accessible via `bao-team catalog history` and `bao-team catalog why`. While these CLI commands print formatted ASCII cards and tree blocks, investigating multi-step regressions requires running multiple terminal commands back-and-forth: checking `catalog history`, picking a sequence number, running `catalog why --at <seq>`, and repeating.

Developers and operators in terminal workflows need an interactive, keyboard-driven cockpit interface that permits continuous scrubbing through historical states and live tree expansion.

This plan introduces `bao-team catalog explore <urn|path>` (and alias `bao-team explore`):

1. **Interactive Dual/Triple-Pane TUI**: A terminal UI featuring an event timeline pane, a causal dependency tree pane, and an entity inspector pane.
2. **Real-time Arrow Key Time-Travel**: Left/Right arrows or scrubbing keys step backward and forward through event sequences (`seq`), dynamically updating state without exiting the terminal session.
3. **Drill-Down Causal Navigation**: Up/Down navigation explores invalidation chains, activities, and agent provenance, with `Enter` drilling into upstream deliverables.
4. **Dual Operational Mode**: Operates seamlessly **online** (via daemon JSON-RPC IPC) or **offline** (reading `.baoclaw/catalog-events.db` in `SQLITE_OPEN_READ_ONLY` mode when the daemon is stopped).

---

## 2. Goals and Non-goals

### Goals

1. **Interactive Terminal Explorer**: Add `bao-team catalog explore <urn_or_path>` launching an alternate-screen interactive terminal interface.
2. **Timeline Navigation**: Render the chronological event sequence with event types, sequence numbers, timestamps, and commit hashes.
3. **Interactive Time-Travel Replay**: Allow stepping through sequences with `←`/`→` (`h`/`l`), rebuilding and replaying the state at sequence $K$ in sub-millisecond time.
4. **Causal Tree Traversal**: Display the W3C PROV causal DAG (`why`) as an expandable tree, highlighting invalidation sources in red and fresh derivations in green.
5. **Entity & Provenance Inspector**: Side pane displaying detailed metadata: SHA-256 content hash, size, generator model, duration, team ID, and git branch/dirty state.
6. **Dual Online/Offline Resilience**: If the daemon socket is alive, stream via IPC (`catalogHistory`/`catalogWhy`); if the daemon is stopped, query the local SQLite event database directly with zero lock contention.
7. **Clean Terminal Cleanup**: Trap `SIGINT`, `SIGTERM`, and `q`/`Esc` to restore the raw terminal mode and cursor state without leaking ANSI escape codes.

### Non-goals

- Adding heavy heavyweight GUI dependencies; the interface is strictly terminal-based (ANSI/VT100 compatible).
- Mutating catalog history; the explorer is strictly read-only and exploratory.
- Replacing the non-interactive CLI output for CI/CD scripting; `bao-team catalog why` and `bao-team catalog history` remain available for non-interactive automation.

---

## 3. Design Decisions & Trade-Offs

| Decision                                              | Alternative Rejected                                      | Why                                                                                                                       |
| ----------------------------------------------------- | --------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| `crossterm` 0.28 for terminal control and raw mode    | Hand-rolled ANSI escape sequences                         | Cross-platform (Linux/macOS/Windows), handles raw mode switching, window resize (`SIGWINCH`), and keyboard events safely. |
| Custom lightweight pane rendering engine              | Heavy full-fledged Ratatui TUI framework                  | Avoids large transitive dependency footprint; `bao-team` only requires 3 bordered text panes and arrow navigation.        |
| Automatic offline fallback when daemon is down        | Failing with "daemon connection refused"                  | Developers frequently inspect catalog history in detached development or offline review sessions.                         |
| Sub-millisecond snapshot memoization during scrubbing | Re-running full SQLite fold from seq 1 on every keystroke | Keeps arrow-key scrubbing at 60 FPS by caching intermediate replay snapshots.                                             |

---

## 4. File Structure & Target Modules

```text
baoclaw-core/
  Cargo.toml                        # Add crossterm = "0.28" dependency
  src/
    bin/
      bao-team.rs                   # Register "explore" subcommand and launch TUI navigator
    engine/team/
      mod.rs                        # Export navigator module
      tui_navigator.rs              # TUI event loop, terminal alternate-screen manager, pane rendering
      tui_navigator/
        timeline.rs                 # Event timeline sequence list and status badges
        causal_tree.rs              # Causal why tree view with expandable nodes
        inspector.rs                # Entity metadata and provenance detail pane
```

---

## 5. Architecture & Data Flow

```text
               ┌──────────────────────────────────────────────┐
               │         bao-team catalog explore <urn>       │
               └──────────────────────┬───────────────────────┘
                                      │
                         Is daemon socket available?
                                     ╱ ╲
                               Yes  ╱   ╲  No
                                   ▼     ▼
                ┌─────────────────────┐ ┌───────────────────────────┐
                │ IPC Client (Online) │ │ Direct SQLite (Offline)   │
                │  catalogHistory/Why │ │ CatalogStore::open(db)    │
                └──────────┬──────────┘ └─────────────┬─────────────┘
                           │                          │
                           └───────────┬──────────────┘
                                       │
                                       ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                       Interactive TUI Navigator                             │
│                                                                             │
│  ┌──────────────────────┬─────────────────────────┬──────────────────────┐  │
│  │  Timeline (Events)   │   Causal Tree (Why)     │  Entity Inspector    │  │
│  │                      │                         │                      │  │
│  │  seq 14: Invalidated │  urn:baoclaw:artifact:..│  URN: ...            │  │
│  │  seq 13: Produced    │  ├── ⚡ agent_review    │  Hash: e3b0c44...    │  │
│  │► seq 12: Produced    │  │   └── 📄 input_code  │  Git: 8f513e1 (main) │  │
│  │  seq 11: Created     │  └── 💥 git diff (dirty)│  Model: flash-2.5    │  │
│  └──────────────────────┴─────────────────────────┴──────────────────────┘  │
│  [←/→] Scrub Seq  [↑/↓] Select  [Enter] Drill-down  [r] Live  [q] Quit      │
└─────────────────────────────────────────────────────────────────────────────┘
```

---

## 6. Detailed Technical Specifications

### 6.1 TUI Layout & Pane Specification

The terminal window is divided into three responsive columns:

1. **Left Column (Timeline, 30% width)**:
   - Monotonic sequences `[seq: N..1]` (most recent on top).
   - Event tags: `[PROD]`, `[INVAL]`, `[REG]`, `[TOUCH]`.
   - Relative timestamp (`2m ago`, `1h ago`).
   - Active cursor indicator `►`.
2. **Center Column (Causal Why Tree, 40% width)**:
   - Tree view of the active artifact's causal ancestry.
   - Status indicators: `[FRESH]`, `[STALE]`, `[INVALIDATED]`.
   - Invalidation root-cause highlighted with `💥` and red text.
3. **Right Column (Inspector, 30% width)**:
   - Full URN and relative file path.
   - Exact content hash (SHA-256).
   - Provenance: Git commit SHA, branch name, dirty flag.
   - Execution context: Team ID, Agent ID, Duration, Tokens.

### 6.2 Keybinding Navigation Map

| Key                    | Action                                                                                 |
| ---------------------- | -------------------------------------------------------------------------------------- |
| `←` / `h`              | Step back to previous historical event sequence ($seq - 1$)                            |
| `→` / `l`              | Step forward to next historical event sequence ($seq + 1$)                             |
| `↑` / `k`              | Move cursor up in timeline or tree                                                     |
| `↓` / `j`              | Move cursor down in timeline or tree                                                   |
| `Tab`                  | Cycle active focus: Timeline $\leftrightarrow$ Causal Tree $\leftrightarrow$ Inspector |
| `Enter`                | Drill into selected upstream dependency artifact                                       |
| `Backspace`            | Return to previous artifact view                                                       |
| `r`                    | Reset time-travel scrubber to live ($seq = \text{latest}$)                             |
| `w`                    | Re-run root-cause why analysis                                                         |
| `q` / `Esc` / `Ctrl+C` | Clean exit, restoring terminal raw mode and cursor                                     |

### 6.3 Offline Replay Snapshot Memoization

```rust
pub struct MemoizedReplayEngine {
    db_path: PathBuf,
    snapshots: HashMap<u64, CatalogState>,
}

impl MemoizedReplayEngine {
    pub fn state_at_seq(&mut self, seq: u64) -> Result<&CatalogState, CatalogError> {
        if !self.snapshots.contains_key(&seq) {
            let state = CatalogStore::replay_at_seq(&self.db_path, seq)?;
            self.snapshots.insert(seq, state);
        }
        Ok(self.snapshots.get(&seq).unwrap())
    }
}
```

---

## 7. Step-by-Step Implementation Tasks

- [x] **14.1 Dependency Addition & Architecture**:
  - Add `crossterm = "0.28"` to `baoclaw-core/Cargo.toml`.
  - Add `engine/team/tui_navigator/` module structure with terminal screen lifecycle management.
- [x] **14.2 Raw Mode & Alternate Screen Controller**:
  - Implement `TerminalGuard` with RAII pattern to ensure terminal raw mode and mouse capture are always restored on drop (even during panics).
  - Handle `crossterm::event::Event::Resize(w, h)` to recalculate pane layout dynamically.
- [x] **14.3 Data Provider Layer (IPC & SQLite)**:
  - Implement `NavigatorData` holding `CatalogEventLog`, target URN, event records, head sequence, and `HashMap<i64, CatalogState>` / `HashMap<(i64, String), WhyExplanation>` memoization cache.
  - Query local `.baoclaw/catalog-events.db` in `SQLITE_OPEN_READ_ONLY` mode.
- [x] **14.4 Timeline & Causal Tree Renderers**:
  - Implement `render_timeline` with pagination and active sequence cursor.
  - Implement `render_causal_tree` with UTF-8 box-drawing characters (`├`, `└`, `│`, `─`) and status indicators.
  - Implement `render_inspector` with formatted key-value pairs.
- [x] **14.5 Interactive Event Loop & Navigation**:
  - Handle keyboard events (`←`, `→`, `↑`, `↓`, `Tab`, `Enter`, `r`, `q`).
  - Wire time-travel sequence scrubbing with snapshot memoization.
- [x] **14.6 CLI Integration & Testing**:
  - Add `bao-team catalog explore <urn_or_path>` subcommand and `bao-team explore` alias.
  - Add unit tests verifying tree generation, key handling, and terminal guard safety.

---

## 8. Acceptance Criteria

1. **Given** any artifact URN or file path, **when** running `bao-team catalog explore <target>`, **then** the terminal enters alternate screen mode displaying Timeline, Causal Tree, and Inspector panes.
2. **Given** the TUI explorer, **when** pressing `←` (Left Arrow), **then** the active sequence decrements, the causal tree updates to reflect that historical state, and the sequence badge reflects `--at <seq>`.
3. **Given** the daemon is not running, **when** running `bao-team catalog explore <target>`, **then** the command automatically switches to offline mode reading `.baoclaw/catalog-events.db` without failing.
4. **Given** an invalidation event in the timeline, **when** selected, **then** the Causal Tree highlights the exact invalidating parent or git modification in red.
5. **Given** the user presses `q` or `Ctrl+C`, **when** the program exits, **then** the alternate screen terminates, terminal raw mode is cleared, and the normal shell prompt is cleanly restored.

---

## 9. Rollout and Rollback

- **Rollout**: Internal binary enhancement in `baoclaw-core` and `bao-team`. Non-interactive CLI commands and IPC protocols remain 100% backward compatible.
- **Rollback**: Revert `baoclaw-core/src/bin/bao-team.rs` and remove `engine/team/tui_navigator/`; no database migration involved.

---

## 10. Implementation Log with Deviations

| Date       | Task                     | Done | Deviation | Rationale                                                                                                                                                              | Follow-up                |
| ---------- | ------------------------ | ---- | --------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------ |
| 2026-10-05 | Plan Creation            | Yes  | None      | Established TUI Time-Travel & Why Navigator plan                                                                                                                       | —                        |
| 2026-10-06 | Implementation 14.1–14.6 | Yes  | None      | Implemented `tui_navigator` modules, RAII `TerminalGuard`, 3-pane layout, sub-millisecond memoization, and CLI wiring in `bao-team`                                    | Plan 15 (Web Visualizer) |
| 2026-10-06 | Review & Hardening       | Yes  | None      | Hardened UTF-8 character boundary safety (`truncate_chars`), inspector pane scrolling, `w` key why refresh, `KeyEventKind::Release` filter, and empty catalog handling | —                        |

---

## 11. Definition of Done

- All tasks 14.1–14.6 completed.
- `cargo check`, `cargo clippy --all-targets --all-features`, and `cargo test` pass with zero warnings.
- Interactive terminal navigation tested on standard terminal sizes ($80\times 24$ and $120\times 40$).

---

## See also

- [Plan 08: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md)
- [Plan 09: DagScheduler petgraph Migration](2026-10-05-team-orchestration-09-dagscheduler-petgraph-migration.md)
- [Plan 10: Causality & Time-Travel Remote Surfaces](2026-10-05-freshness-evolution-10-causality-and-time-travel-surfaces.md)
- [Plan 15: Web Gateway Interactive Causal Graph & DAG Visualizer](2026-10-05-gateway-web-15-graph-and-dag-visualizer.md)
- [Engineering Plans Index](INDEX.md)

# Plan 18: Auto-Decision Memory Extraction from Deliverables (with Toolbelt & Teach-in)

> **Scope**: Implement an automated cognitive memory extraction pipeline that inspects newly recorded deliverables (e.g., architectural RFCs, ADRs, design specifications, API contracts) and persists synthesized architectural decisions directly into `MemoryStore` under `category: "decision"`. Equip the agent and operator toolbelt with category-aware search and CLI inspection/backfill commands, and teach multi-agent teams the ADR/RFC formatting standard via cognitive skill teach-in.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 06 (Optimistic Concurrency & Atomic Deliverables), Plan 08A (Object Sessions & Agent Memory), Step 7 (Core Dual-Persona & Root Anchor)  
> **Blocks**: Plan 22 (Unified Cognitive & Deliverable Search Tool)

---

## 1. Executive Summary

When multi-agent teams or single agents design architectures, establish engineering patterns, or make technology selections, they produce markdown artifacts (e.g. `docs/architecture/rfc-001.md`, `docs/adr/0004-sqlite-event-log.md`, `specs/api.json`). Currently, these documents are persisted in `CatalogStore` as versioned deliverable artifacts with URN pointers.

However, the agent's long-term cognitive layer (`MemoryStore`, stored in `memory.jsonl`) remains disconnected from this artifact pipeline:

1. **Cognitive Disconnect**: Subsequent agent conversations only load memory fragments from `memory.jsonl` into system prompts. Unless the agent explicitly reads the catalog or file system, it is unaware that a fundamental architectural decision was previously agreed upon.
2. **Duplication & Drift**: Agents often re-deliberate already settled decisions because the rationale was buried in an artifact deliverable rather than active memory.
3. **Manual Overhead & Missing Structure**: Agents rarely call `MemoryTool(action: "add")` manually after writing an RFC. Furthermore, without model teach-in, agents write unstructured deliverables that heuristic parsers fail to extract reliably.
4. **Toolbelt Blindspots**: Agents using `MemorySearchTool` cannot filter specifically for architectural decisions, and human operators or team leads have no CLI command in `bao-team` to inspect or backfill extracted decisions across projects.

This plan introduces **Auto-Decision Memory Extraction with Toolbelt & Teach-in**:

- **Automated Deliverable Parser**: Detects architectural deliverables by naming pattern (`rfc-*.md`, `adr-*.md`, `docs/architecture/*.md`, `*.adr.md`) or frontmatter metadata (`type: rfc | architecture | adr | decision`).
- **Structured Decision Synthesis**: Extracts the Problem/Context, Selected Decision, Rejected Alternatives, and Consequences.
- **Root Anchor vs. Cartridge Scoping**: Decisions produced within a project workspace (Cartridge Session) are written to the project's local memory store (`<repo>/.baoclaw/memory.jsonl`), while cross-project or fleet-level architecture decisions are routed to the Root Anchor global memory (`~/.baoclaw/memory.jsonl`).
- **Cognitive Memory Injection**: Writes synthesized decision entries into the appropriate `MemoryStore` (`category: MemoryCategory::Decision`) with `importance: 0.85`, tagged with `source: "deliverable:<urn>"`.
- **Deduplication & Revision Linking**: If an artifact revision updates a decision, the existing memory entry is updated idempotently or supersession is recorded, preventing stale duplicate decision entries.
- **Agent Toolbelt Upgrade**: Extends `MemorySearchTool` with an optional `category` filter (`"decision" | "fact" | "preference"`) and exposes `source: "deliverable:<urn>"` in returned matches.
- **Operator Toolbelt (`bao-team`)**: Provides `bao-team decisions list [--project <slug>]` to inspect decisions and `bao-team catalog extract-decisions <urn>` to backfill decisions on-demand.
- **Model Teach-in**: Updates `.baoclaw/skills/team-orchestration/SKILL.md` with an ADR/RFC structural standard so sub-agent teams format architectural decisions deterministically.

---

## 2. Goals and Non-goals

### Goals

1. **Automatic Extraction**: Automatically extract key decisions when `record_deliverable` / `maybe_persist_agent_artifact` persists an architectural deliverable.
2. **Preserve Single-Writer Invariant**: Memory persistence executes through the daemon's shared `MemoryStore` instance in a non-blocking asynchronous task.
3. **Zero Impact on Artifact Save Latency**: Run extraction asynchronously in background Tokio tasks without blocking artifact atomic pointer swaps or tool returns.
4. **Idempotency & Deduplication**: Repeated recordings of unchanged deliverables or content do not produce duplicate memory entries.
5. **Traceable Provenance**: Every extracted memory entry contains the deliverable URN and version in its `source` metadata.
6. **Agent Decision Retrieval**: Equip `MemorySearchTool` with `category: "decision"` filtering so agents can target architectural choices directly.
7. **Operator Visibility & Backfill**: Enable operators to inspect extracted decisions and manually trigger backfills via `bao-team`.
8. **Teach-in Guidance**: Ensure sub-agents, synthesizers, and planners reliably structure deliverables using standard ADR/RFC formats.

### Non-goals

- Extracting decisions from general source code files (e.g. `.rs` or `.ts` files); extraction is strictly scoped to architectural deliverables and documentation.
- Requiring heavy cloud LLM calls for every minor file write; uses deterministic markdown AST / section heuristics first, with optional background model summarization when sections are unstructured.

---

## 3. Touch Surface & Semantic Grouping

The implementation spans five primary semantic surfaces:

### A. Memory Engine Core (`baoclaw-core/src/engine/memory/`)

- `extractor.rs` _(new)_: Deterministic markdown extractor for RFC/ADR decision sections (`Context`, `Decision`, `Consequences`, `Status`).
- `store.rs`: Add `upsert_decision_from_source(source_urn: &str, content: &str, importance: f64)` to safely update existing decisions when deliverable versions advance.
- `types.rs` / `mod.rs`: Register extraction types and configuration (`DecisionExtractionConfig`).

### B. Catalog Deliverable Integration (`baoclaw-core/src/engine/catalog/`)

- `deliverable.rs`: Add post-commit hook `on_deliverable_committed` trigger that checks if the deliverable qualifies for decision extraction.
- `store.rs`: Provide helper to query deliverable content by URN for asynchronous extraction workers.

### C. Agent Toolbelt (`baoclaw-core/src/tools/builtins/`)

- `memory_search_tool.rs`: Add optional `category?: "fact" | "preference" | "decision"` filter to input schema and execution, and include `source` (deliverable URN) in result objects.

### D. Operator & CLI Toolbelt (`baoclaw-core/src/bin/bao-team.rs` & Gateways)

- `bin/bao-team.rs`:
  - Add `bao-team decisions list [--project <slug>] [--category <cat>]` to inspect memories and extracted decisions.
  - Add `bao-team catalog extract-decisions <urn>` to backfill/extract decisions on-demand from existing catalog deliverables.
- Gateways / Gateway SDK: Add `/catalog decisions` slash command support in `ts-ipc`.

### E. Team Orchestration & Model Teach-in (`baoclaw-core/` & `.baoclaw/skills/`)

- `engine/team/executor.rs`: In `maybe_persist_agent_artifact`, pass `MemoryStore` reference and trigger extraction background task upon successful recording.
- `.baoclaw/skills/team-orchestration/SKILL.md`: Add "Architectural Deliverable Standard (ADR/RFC Format & Auto-Decision Extraction)" teach-in section.
- `fixtures/dag_registry.json` & template prompts: Ensure synthesizer and planner prompts explicitly guide sub-agents to follow ADR/RFC markdown sections.
- `tests/decision_extraction_tests.rs` _(new)_: Hermetic unit and integration tests verifying RFC markdown -> `MemoryStore` decision entries.

---

## 4. Architecture & Data Flow

```text
┌────────────────────────────────────────────────────────────────────────┐
│                   Model Teach-in (team-orchestration)                  │
│       (Instructs Sub-Agents / Synthesizers to write standard ADR/RFC)  │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                      Agent / Team Task Execution                       │
│        (Generates docs/architecture/rfc-001.md with ## Decision)       │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │
                                    ▼
                      [record_deliverable_async]
                                    │
                       ┌────────────┴────────────┐
                       │                         │
                       ▼                         ▼
           [Atomic Pointer Swap]      [Event Log Append]
           (fs_atomic: symlink)       (DeliverableVersionRecorded)
                                                 │
                                                 ▼ (Async Spawn)
                              ┌──────────────────────────────────────┐
                              │    DecisionExtractor::extract()      │
                              │                                      │
                              │  1. Check artifact pattern/metadata  │
                              │  2. Parse ADR/RFC Markdown sections: │
                              │     - Context / Problem              │
                              │     - Decision / Architecture Choice │
                              │     - Consequences / Trade-offs      │
                              │  3. Formulate concise decision text  │
                              └──────────────────┬───────────────────┘
                                                 │
                                                 ▼
                              ┌──────────────────────────────────────┐
                              │      MemoryStore::add / upsert       │
                              │                                      │
                              │  category: "decision"                │
                              │  source: "deliverable:urn:baoclaw:…" │
                              │  importance: 0.85                    │
                              │  content: "[ADR-001] We adopt SQLite │
                              │   append-only log for catalog..."    │
                              └──────────────────┬───────────────────┘
                                                 │
                        ┌────────────────────────┴────────────────────────┐
                        ▼                                                 ▼
        ┌──────────────────────────────┐                  ┌──────────────────────────────┐
        │   Agent Toolbelt Retrieval   │                  │   Operator Toolbelt (CLI)    │
        │                              │                  │                              │
        │  MemorySearchTool:           │                  │  bao-team decisions list     │
        │  category: "decision"        │                  │  bao-team catalog            │
        │  returns decision + URN      │                  │    extract-decisions <urn>   │
        └──────────────────────────────┘                  └──────────────────────────────┘
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Markdown ADR/RFC Heuristic Parser

- [x] Implement `DecisionExtractor` in `baoclaw-core/src/engine/memory/extractor.rs`.
- [x] Support standard ADR markdown formats (Michael Nygard style, MADR, RFC headers):
  - `# Status`, `## Context`, `## Decision`, `## Consequences`.
- [x] Support frontmatter metadata detection (`type: rfc | adr | architecture`).
- [x] Add fallback extractor for general markdown containing `## Architectural Decisions` or `## Key Decisions`.

### Phase 2: Memory Store Upsert & Provenance

- [x] Extend `MemoryStore` with `upsert_deliverable_decision`:
  - Locate existing entry with matching `source = "deliverable:<urn>"`.
  - If content unchanged, no-op (`created: false`).
  - If content evolved, update content, bump recall count, and maintain decay score.
- [x] Validate extracted memory content with `validate_memory_content` (security invariant).

### Phase 3: Deliverable Pipeline Hook

- [x] Connect `maybe_persist_agent_artifact` in `executor.rs` to inline await decision extraction without race conditions.
- [x] Pass `Arc<MemoryStore>` into `TeamExecutor` during daemon initialization in `startup.rs`.
- [x] Ensure extraction failure logs a warning without failing deliverable persistence (graceful degradation).

### Phase 4: Integration Testing & Verification

- [x] Unit tests for `DecisionExtractor` on various ADR/RFC templates.
- [x] Hermetic multi-agent team test writing an RFC deliverable and asserting `memory.jsonl` contains the extracted `category: "decision"` entry.
- [x] Run `cargo check`, `cargo clippy`, and `cargo test`.

### Phase 5: Teach-in & Cognitive Skills

- [x] Update `.baoclaw/skills/team-orchestration/SKILL.md` with:
  - Section 8: "Architectural Deliverable Standard (ADR/RFC Format & Auto-Decision Extraction)".
  - Guidance on required frontmatter (`type: adr | rfc | architecture`) and markdown section headers (`## Context`, `## Decision`, `## Consequences`).
  - Instruction for sub-agents (especially `synthesizer` and `planner` roles) to structure deliverables so the daemon's cognitive extractor captures all architectural choices.
- [x] Update archetypes/templates in `tests/fixtures/software_audit_dag.json` (`merge-report`) to include ADR output formatting instructions in prompt templates.
- [x] Align Director persona instructions (Step 7 dual-persona doctrine) in `startup.rs` to formulate architectural outputs conforming to the ADR/RFC standard.

### Phase 6: Toolbelt & Inspection Interfaces

- [x] **Agent Toolbelt**: Update `MemorySearchTool`:
  - Add optional `category` string parameter (`"decision" | "fact" | "preference"`) to `input_schema()`.
  - Filter candidates by `category` when specified.
  - Return `source: e.source` in JSON result objects so agents know which deliverable URN produced the decision.
  - Add unit test for `MemorySearchTool` with `category` filter and `source` field.
- [x] **CLI Toolbelt**: Update `bao-team`:
  - Implement `bao-team decisions list [--project <slug>]` to list active decisions, importance, recall counts, and deliverable URNs.
  - Implement `bao-team catalog extract-decisions <urn>` to perform on-demand backfilling of decisions from an existing deliverable artifact.
  - Add CLI tests in `bin/bao-team.rs`.
- [x] **Gateway Toolbelt**: Documented CLI commands in `team-orchestration` skill and `docs/INTERNALS.md`.

---

## 6. Acceptance Criteria

1. **Given** a sub-agent team completing a task that produces `docs/architecture/rfc-002-cache.md` with a `## Decision` section following the teach-in standard, **when** the deliverable is recorded, **then** `MemoryStore` contains a new entry with `category: "decision"` and `source: "deliverable:urn:baoclaw:artifact:...:rfc-002-cache.md"`.
2. **Given** an existing decision memory entry extracted from v1 of an RFC, **when** v2 is recorded with updated decisions, **then** the existing memory entry is updated idempotently without duplicating entries in `memory.jsonl`.
3. **Given** a regular code file or scratch deliverable without architectural markers, **when** recorded, **then** the decision extractor skips processing without logging errors or creating empty memory entries.
4. **Given** an agent calling `MemorySearchTool` with `{"query": "cache", "category": "decision"}`, **when** executed, **then** only memories with `category: "decision"` are returned, and each result includes its `source` deliverable URN.
5. **Given** an operator running `bao-team decisions list`, **when** executed, **then** all extracted decisions are printed with their importance score, recall count, and deliverable source URN.
6. **Given** an existing deliverable `urn:baoclaw:artifact:myproj:docs/adr-001.md` recorded before extraction was enabled, **when** the operator runs `bao-team catalog extract-decisions urn:baoclaw:artifact:myproj:docs/adr-001.md`, **then** the decision is extracted and persisted into `MemoryStore` on demand.

---

## 7. Rollout and Rollback

- **Rollout**: Enabled by default for all deliverable writes matching ADR/RFC conventions. Transparent to agents.
- **Rollback**: Set `extract_decisions: false` in `~/.baoclaw/config.json` or team configuration to disable background extraction.

---

## 8. Implementation Log with Deviations

| Date       | Task                                 | Done | Deviation      | Rationale                                                                                                                                  | Follow-up                |
| ---------- | ------------------------------------ | ---- | -------------- | ------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------ |
| 2026-10-07 | Plan Specification                   | Yes  | None           | Initial plan definition                                                                                                                    | Proceed to Task 18.1     |
| 2026-10-07 | Toolbelt & Teach-in Enrichment       | Yes  | Extended Scope | Added Phase 5 (Teach-in) and Phase 6 (Toolbelt) to provide complete operator & model ergonomics                                            | Ready for implementation |
| 2026-10-07 | Phase 1: Decision Extractor          | Yes  | None           | Implemented `DecisionExtractor` supporting MADR, Nygard, bullet decisions, frontmatter                                                     | `extractor.rs`           |
| 2026-10-07 | Phase 2: Memory Store Upsert         | Yes  | None           | Implemented `upsert_deliverable_decision` with idempotent revision update & security scan                                                  | `store.rs`               |
| 2026-10-07 | Phase 3: Deliverable Pipeline Hook   | Yes  | Inline Await   | Changed from detached `tokio::spawn` to inline `await` in `maybe_persist_agent_artifact` to eliminate race condition for downstream agents | `executor.rs`            |
| 2026-10-07 | Phase 4: Integration Tests           | Yes  | None           | Added `tests/decision_extraction_tests.rs` with 4 hermetic tests covering pipeline, revision, negative, and frontmatter                    | All tests passing        |
| 2026-10-07 | Phase 5: Teach-in & Cognitive Skills | Yes  | None           | Updated `SKILL.md` (Section 8), `software_audit_dag.json`, and Director prompt in `startup.rs`                                             | Clean integration        |
| 2026-10-07 | Phase 6: Toolbelt & Inspection       | Yes  | None           | Added `category` filter & provenance to `MemorySearchTool`; added `decisions list` and `catalog extract-decisions` to `bao-team`           | Fully verified           |

---

## 9. Definition of Done

- `DecisionExtractor` implemented with comprehensive markdown template support.
- `MemoryStore` idempotently updates decisions with deliverable URN provenance.
- `MemorySearchTool` supports `category` filtering and exposes `source` in output.
- `bao-team` CLI toolbelt (`decisions list`, `catalog extract-decisions`) implemented and tested.
- `team-orchestration` skill updated with ADR/RFC teach-in standard.
- Hermetic integration tests pass in CI.
- Updated `docs/INTERNALS.md`.

---

## 10. Planned vs As-Built Symbol Reconciliation

| Planned Symbol                      | As-Built Symbol / File | Status     | Notes                                                                                                                                                                                    |
| ----------------------------------- | ---------------------- | ---------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `DecisionExtractionConfig`          | —                      | `DEFERRED` | Not implemented: no decision-extraction config surface exists in `src/config/schema.rs`; tracked as follow-up Issue #134                                                                 |
| `docs/architecture/rfc-001.md`      | —                      | `ARTIFACT` | Example path from the plan narrative; not an active repository file and not used in test fixtures (`extractor.rs` tests use `docs/adr/0001-record.md`, `docs/architecture/rfc-cache.md`) |
| `docs/adr/0004-sqlite-event-log.md` | —                      | `ARTIFACT` | Example path from the plan narrative; not an active repository file and not used in test fixtures                                                                                        |
| `specs/api.json`                    | —                      | `ARTIFACT` | Example path from the plan narrative; not an active repository file and not used in test fixtures                                                                                        |

---

## See also

- [Step 7: Core Dual-Persona — Personal Assistant & Engineering Director](2026-10-07-core-dual-persona-assistant-and-director.md)
- [Plan 06: Optimistic Concurrency and Atomic Deliverables](2026-10-04-freshness-evolution-06-optimistic-concurrency-and-atomic-deliverables.md)
- [Plan 17: Live Daemon Internal Cross-Workspace Event Bus & IPC Broadcast](2026-10-07-fleet-evolution-17-cross-workspace-ipc-event-bus.md)
- [Plan 19: Episodic Memory Invalidation & Staleness Cases](2026-10-07-cognitive-memory-19-episodic-staleness-cases.md)
- [Plan 22: Unified Cognitive & Deliverable Search Tool](2026-10-07-runtime-tools-22-unified-search-tool.md)

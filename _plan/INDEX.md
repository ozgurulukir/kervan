# BaoClaw Engineering Plans Index

> **Directory**: `_plan/`  
> **Status**: Active Central Index for Architectural & Engineering Plans

This index tracks all active, completed, and proposed engineering plans across BaoClaw.
For historical architecture series gap classifications and prioritized technical debt, see the [Architecture Debt Ledger](ARCH_DEBT_LEDGER.md).

---

## Implementation Sequence & Roadmap Phases

The engineering roadmap is organized into 5 sequential execution phases (all completed):

### Completed Phases (Phase 1 – Phase 3)

| Step  | Plan                                                                                                                               | Focus Area                          | Depends on               | Strategic Value                                                                                             | Status    |
| ----- | ---------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------- | ------------------------ | ----------------------------------------------------------------------------------------------------------- | --------- |
| **1** | [Plan 11: Multi-Workspace & Project Discovery Tool](2026-10-05-runtime-tools-11-project-tool.md)                                   | Agent Tools (`baoclaw-core`)        | None                     | Lowest risk, establishes project discovery baseline before fleet dispatch and multi-project catalog.        | Completed |
| **2** | [Plan 12: Autonomous Cron & Reminder Tool](2026-10-05-runtime-tools-12-cron-tool.md)                                               | Agent Tools (`baoclaw-core`)        | None                     | Equips LLM agent with autonomous recurring jobs, periodic audits, and delayed reminders.                    | Completed |
| **3** | [Plan 13: Background Task Management Tool](2026-10-05-runtime-tools-13-task-tool.md)                                               | Agent Tools (`baoclaw-core`)        | None                     | Unblocks long-running async background builds and benchmarks with anti-forkbomb safety.                     | Completed |
| **4** | [Plan 14: TUI Time-Travel & Why Navigator](2026-10-05-team-orchestration-14-tui-time-travel-and-why-navigator.md)                  | Terminal Cockpit (`bao-team`)       | Plans 08, 09, 10         | Interactive terminal explorer for event timeline scrubbing and causal graph drill-down (online & offline).  | Completed |
| **5** | [Plan 15: Web Gateway Interactive Graph & DAG Visualizer](2026-10-05-gateway-web-15-graph-and-dag-visualizer.md)                   | Web Surface (`gateways/web`)        | Plans 08, 09, 10         | Browser-based interactive Mermaid/SVG causality graphs and animated live task DAG execution.                | Completed |
| **6** | [Plan 16: Cross-Project Asset & Dependency Tracking](2026-10-05-freshness-evolution-16-cross-project-asset-dependency-tracking.md) | Fleet Architecture (`baoclaw-core`) | Plans 05, 06, 08, 10, 11 | Scales single-repo catalog into a federated fleet catalog with cross-project causality and freshness gates. | Completed |

### Completed Phase 4: Cognitive Memory, Fleet Event Bus & Unified Search

| Step    | Plan                                                                                                                                                | Focus Area                                      | Depends on                | Strategic Value                                                                                                                                                                                                                                                  | Status    |
| ------- | --------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------- | ------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------- |
| **7**   | [Refactor: Core Dual-Persona — Personal Assistant & Engineering Director](2026-10-07-core-dual-persona-assistant-and-director.md)                   | Orchestration Core (`baoclaw-core`)             | Refactor Home Isolation   | Establishes Root Anchor Context vs Cartridge Sessions, codifies dual-persona triage, and eliminates context poisoning as cognitive foundation for Phase 4.                                                                                                       | Completed |
| **8**   | [Plan 17: Live Daemon Internal Cross-Workspace Event Bus & IPC Broadcast](2026-10-07-fleet-evolution-17-cross-workspace-ipc-event-bus.md)           | Fleet IPC (`baoclaw-core`)                      | Plans 16, 07              | In-memory pub/sub invalidation across sessions and streaming IPC broadcast over single daemon socket without polling.                                                                                                                                            | Completed |
| **9**   | [Plan 18: Auto-Decision Memory Extraction from Deliverables (with Toolbelt & Teach-in)](2026-10-07-cognitive-memory-18-auto-decision-extraction.md) | Cognitive Memory & Toolbelt (`baoclaw-core`)    | Plans 06, 08A, Step 7     | Extracts decisions into Root Anchor global memory vs project Cartridge memory under `category: "decision"`, equips agent/operator toolbelt, and teaches ADR/RFC format.                                                                                          | Completed |
| **10**  | [Plan 19: Episodic Memory Invalidation & Staleness Cases](2026-10-07-cognitive-memory-19-episodic-staleness-cases.md)                               | Cognitive Memory (`baoclaw-core`)               | Plans 16, 17, 08/10       | Synthesizes cause-and-effect breakage and staleness incidents into team episodic memory.                                                                                                                                                                         | Completed |
| **11**  | [Plan 20: Ephemeral Git Worktree Team Workspaces](2026-10-07-team-orchestration-20-git-worktree-team-workspaces.md)                                 | Team Engine (`baoclaw-core`)                    | Plans 07A, 09, 06, Step 7 | Enforces physical Cartridge Session isolation using detached git worktrees for parallel DAG waves.                                                                                                                                                               | Completed |
| **11B** | [Plan 20B: Config Schema Typing & Operational Knobs](2026-10-07-config-evolution-20b-schema-typing-and-knobs.md)                                    | Configuration Core (`baoclaw-core`)             | Plan 20, Step 7           | Unifies and strongly types all config sections (`permissions`, `memory`, `gateways`, `search`, `image`, `network`) and replaces hardcoded operational timeouts with knobs.                                                                                       | Completed |
| **11C** | [Plan 20C: Dynamic Config Hot-Reload & IPC Mutation](2026-10-07-config-evolution-20c-hot-reload-and-ipc-mutation.md)                                | Runtime Concurrency (`baoclaw-core` / `ts-ipc`) | Plan 20B                  | Replaces static OnceLocks with live atomics, implements `config.reload` and `config.set` JSON-RPC IPC, and adds `/config reload`/`set` CLI commands.                                                                                                             | Completed |
| **11D** | [Plan 20D: TypeScript Unified Config SDK & Gateway Consolidation](2026-10-07-config-evolution-20d-typescript-sdk-and-gateways.md)                   | TypeScript SDK (`ts-ipc` / `gateways`)          | Plan 20B                  | Creates single source of truth `baoclaw-ipc/config` and refactors CLI, TUI, Telegram, Feishu, WhatsApp, and Web gateways to eliminate duplicated loaders.                                                                                                        | Completed |
| **11E** | [Plan 20E: Hierarchical Config Scoping & Launch Flags](2026-10-07-config-evolution-20e-hierarchical-scoping-and-cli-flags.md)                       | Startup Orchestration (`baoclaw-core`)          | Plan 20B                  | Adds `--config <path>`, `--model`, `--profile` daemon CLI flags, implements allowlist-restricted project-local `<cwd>/.baoclaw/config.json` overrides (untrusted repo config cannot set permissions/credentials/network), and standardizes `BAOCLAW_*` env vars. | Completed |
| **12**  | [Plan 21: Fleet-Wide Hybrid Semantic Deliverable Search](2026-10-07-catalog-search-21-fleet-hybrid-semantic-search.md)                              | Catalog Search (`baoclaw-core`)                 | Plans 16, 04, 11, 20B     | BM25 lexical + dense vector hybrid search with RRF over URNs, summaries, and schemas across all workspaces.                                                                                                                                                      | Completed |
| **13**  | [Plan 22: Unified Cognitive & Deliverable Search Tool](2026-10-07-runtime-tools-22-unified-search-tool.md)                                          | Agent Tools (`baoclaw-core` / CLI)              | Plans 18, 19, 21, Step 7  | Implements Home Base Cross-Session Lens Read-Through to query project decisions without context switching.                                                                                                                                                       | Completed |

### Completed Phase 5: Distributed Fleet & Multi-Host Mesh Architecture

| Step   | Plan                                                                                                                                               | Focus Area                      | Depends on                  | Strategic Value                                                                                                                                                                                                                                                                                  | Status    |
| ------ | -------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------- | --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------- |
| **14** | [Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport](2026-10-12-fleet-mesh-23a-identity-and-transport.md)              | Mesh Security (`baoclaw-core`)  | Plans 17, 20B, 20E          | Sovereign Ed25519 identities (`ed25519-dalek`), automatic public key exchange, First-Encounter Consent Gate auto-pinning, `snow` transport, wire DLP.                                                                                                                                            | Completed |
| **15** | [Plan 23B: Local Network Zero-Conf Peer Discovery & Pairing Protocol](2026-10-12-fleet-mesh-23b-lan-discovery-and-pairing.md)                      | LAN Networking (`baoclaw-core`) | Plan 23A                    | Discovers instances automatically via `mdns-sd` DNS-SD, automatic public key exchange, and First-Encounter Consent Gate auto-pinning to `mesh_peers.json`.                                                                                                                                       | Completed |
| **16** | [Plan 23C: Distributed Fleet Event Bus Bridge & Reactive State Federation](2026-10-12-fleet-mesh-23c-distributed-event-bus-bridge.md)              | Fleet Pub/Sub (`baoclaw-core`)  | Plans 17, 23A, 23B          | Bridges local Tokio event bus across hosts with anti-echo loop prevention, dynamic subscription filters, and zero-disk-write isolation.                                                                                                                                                          | Completed |
| **17** | [Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Federated Meta-Tools](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)     | Team Engine (`bao-team`)        | Plans 07A, 09, 20, 23A–C    | Store-and-forward cross-box agent mailbox (`AgentMailbox`, Stream `0x04`, envelope transport revived by issue #115 and live), Federated Meta-Tools (`RemoteToolProxy`), cognitive teachings, locality tagging (`local`/`remote`), Consent Gate (Rıza Kapısı), anti-spoofing provenance, and DLP. | Completed |
| **18** | [Plan 23E: Content-Addressed Deliverable Transfer & Federated Omni-Search](2026-10-12-fleet-mesh-23e-cas-deliverable-sync-and-federated-search.md) | Fleet Assets & Omni-Search      | Plans 21, 22, 23A, 23C, 23D | Verifiable `sha2` chunked CAS deliverable streaming (Stream `0x06`, revived in issue #114; PR #128 interim channels superseded) and tenant-isolated federated hybrid search across memory and deliverables with RRF.                                                                             | Completed |

---

## 1. Asset Catalog & Freshness Evolution

The central catalog system for persistent assets, deliverables, staleness detection, and reactive recomputation.

| Plan                                                                                                                                          | Scope                                                                                             | Target Date | Status    |
| --------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------- | ----------- | --------- |
| [Plan 1: Unified Catalog Core & Provenance Engine](2026-09-12-unified-catalog-core-and-provenance.md)                                         | URN addressing, IndexEntry models, naming conventions, JSONL store                                | 2026-09-12  | Completed |
| [Plan 2: Staleness Detection & Freshness Engine](2026-09-12-staleness-detection-and-freshness-engine.md)                                      | Multi-axis staleness checking (git diff, dirty tree, TTL, hashes, `--if-stale`)                   | 2026-09-12  | Completed |
| [Plan 3: Ecosystem Catalog Layers & Cockpit Tooling](2026-09-12-ecosystem-catalog-layers-and-tooling.md)                                      | Pluggable layer adapters (skills, prompts, plugins, memory), CLI & Gateway commands               | 2026-09-12  | Completed |
| [Freshness Evolution 00: Overview & ADR](2026-10-04-freshness-evolution-00-overview-and-adr.md)                                               | Shared defect table (G1–G9), library selection, event schema, and execution order                 | 2026-10-04  | Completed |
| [Plan 4: Event-Sourced Catalog](2026-10-04-freshness-evolution-04-event-sourced-catalog.md)                                                   | SQLite append-only event log (`catalog-events.db`), fold reconstruction, derived export           | 2026-10-04  | Completed |
| [Plan 5: Reactive Freshness Projection](2026-10-04-freshness-evolution-05-reactive-freshness-projection.md)                                   | Red-Green status, Salsa-inspired early cutoff, notify file watching, petgraph closure             | 2026-10-04  | Completed |
| [Plan 6: Optimistic Concurrency and Atomic Deliverables](2026-10-04-freshness-evolution-06-optimistic-concurrency-and-atomic-deliverables.md) | etcd-style `Compare` preconditions, atomic pointer symlink swap (`fs_atomic`), conflict safety    | 2026-10-04  | Completed |
| [Plan 7: Resumable Event Watch](2026-10-04-freshness-evolution-07-resumable-event-watch.md)                                                   | etcd/JetStream-style watch streams from `start_seq`, checkpointed high-water marks, IPC push      | 2026-10-04  | Completed |
| [Plan 8: Causality Graph and Time-Travel](2026-10-04-freshness-evolution-08-causality-graph-and-time-travel.md)                               | OpenLineage/W3C PROV provenance DAG, `why` root-cause trace, `--at <seq>` deterministic replay    | 2026-10-04  | Completed |
| [Plan 10: Causality & Time-Travel Remote Surfaces](2026-10-05-freshness-evolution-10-causality-and-time-travel-surfaces.md)                   | Daemon JSON-RPC IPC (`catalogHistory`/`catalogWhy`), Gateway slash commands, CatalogTool actions  | 2026-10-06  | Completed |
| [Plan 16: Cross-Project Asset & Dependency Tracking](2026-10-05-freshness-evolution-16-cross-project-asset-dependency-tracking.md)            | Multi-workspace federated catalog, cross-repo causality lineage, fleet freshness gates            | 2026-10-06  | Completed |
| [Plan 17: Live Daemon Internal Cross-Workspace Event Bus & IPC Broadcast](2026-10-07-fleet-evolution-17-cross-workspace-ipc-event-bus.md)     | In-memory pub/sub invalidation and streaming IPC broadcast across workspaces inside single daemon | 2026-10-07  | Completed |
| [Plan 21: Fleet-Wide Hybrid Semantic Deliverable Search](2026-10-07-catalog-search-21-fleet-hybrid-semantic-search.md)                        | Lexical BM25 + dense vector semantic search layer with RRF across all fleet deliverables          | 2026-10-07  | Completed |

---

## 2. Multi-Agent Teams & Hybrid Orchestration

The autonomous team execution framework, headless engine kit, session persistence, and hybrid cockpit.

| Plan                                                                                                                | Scope                                                                                    | Target Date | Status    |
| ------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------- | ----------- | --------- |
| [Plan 07A: TeamTool Core Contract](07a-team-tool-core-contract.md)                                                  | TeamTool engine registration, model contract, and task DAG execution                     | 2026-09-11  | Completed |
| [Plan 07B: Model Cognitive Layer](07b-model-prompt-and-skill.md)                                                    | Cognitive prompt templates, team orchestration skills, and system prompt injection       | 2026-09-11  | Completed |
| [Plan 07C: Daemon IPC Streaming](07c-daemon-ipc-loop-streaming.md)                                                  | Daemon JSON-RPC control loop, task streaming events, and run checkpoints                 | 2026-09-11  | Completed |
| [Plan 07D: Hybrid Cockpit & Gateway SDK](07d-bao-team-cockpit-and-gateways.md)                                      | `bao-team` interactive CLI, gateway slash commands (`/team`), and live status rendering  | 2026-09-12  | Completed |
| [Plan 08A: Object Sessions & Sub-Agent Lifecycle](08a-object-sessions-and-agent-lifecycle.md)                       | Persistent agent memory isolation, session storage, and hierarchical sub-agent lifecycle | 2026-09-12  | Completed |
| [Plan 08B: Persistent Home Base Session](08b-persistent-home-session-and-gateways.md)                               | Persistent gateway sessions, multi-gateway message routing, and cross-channel context    | 2026-09-12  | Completed |
| [Plan 08C: Multi-Project Fleet & Dispatch](08c-multiproject-fleet-and-dispatch.md)                                  | Multi-workspace routing, fleet management, and natural language project dispatching      | 2026-09-12  | Completed |
| [Plan 09: DagScheduler petgraph Migration](2026-10-05-team-orchestration-09-dagscheduler-petgraph-migration.md)     | Replace hand-rolled Kahn's algorithm and recursive DFS with `petgraph::StableDiGraph`    | 2026-10-06  | Completed |
| [Plan 14: TUI Time-Travel & Why Navigator](2026-10-05-team-orchestration-14-tui-time-travel-and-why-navigator.md)   | Interactive terminal cockpit for scrubbing event timelines and causal tree navigation    | 2026-10-07  | Completed |
| [Plan 20: Ephemeral Git Worktree Team Workspaces](2026-10-07-team-orchestration-20-git-worktree-team-workspaces.md) | Detached temporary Git worktrees for parallel DAG waves with atomic merge upon success   | 2026-10-07  | Completed |

---

## 3. Cognitive Memory & Agent Knowledge Architecture

Connecting persistent team memory, automated decision synthesis, and episodic incident recording.

| Plan                                                                                                                                                | Scope                                                                                                                                                          | Target Date | Status    |
| --------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------- | --------- |
| [Plan 18: Auto-Decision Memory Extraction from Deliverables (with Toolbelt & Teach-in)](2026-10-07-cognitive-memory-18-auto-decision-extraction.md) | Heuristic RFC/ADR decision extraction into `MemoryStore` (`category: "decision"`), category-aware search toolbelt, CLI inspection, and ADR formatting teach-in | 2026-10-07  | Completed |
| [Plan 19: Episodic Memory Invalidation & Staleness Cases](2026-10-07-cognitive-memory-19-episodic-staleness-cases.md)                               | Automatic synthesis of upstream breakages into episodic incident memory cases with causality paths                                                             | 2026-10-07  | Completed |

---

## 4. Subsystem Architecture & Migrations

Core runtime improvements, terminal interfaces, and protocol upgrades.

| Plan                                                                                                                              | Scope                                                                                                                        | Target Date | Status    |
| --------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------- | ----------- | --------- |
| [Telegram v2 Migration](2026-08-25-telegram-v2-migration.md)                                                                      | Telegram gateway SDK migration, polling resilience, and unified slash command bridge                                         | 2026-08-25  | Completed |
| [TUI v2 Terminal Experience](2026-06-04-tui-v2.md)                                                                                | Collapsible tools, streaming markdown renderer, status gauges, and hotkeys                                                   | 2026-06-04  | Completed |
| [Deep Abort Propagation](2026-05-08-deep-abort-propagation.md)                                                                    | Cooperative cancellation tokens, child process tree SIGINT, and graceful shutdown                                            | 2026-05-08  | Completed |
| [Agent Loop Visibility](2026-05-08-agent-loop-visibility.md)                                                                      | Event streaming, structured thinking visibility, and step metrics                                                            | 2026-05-08  | Completed |
| [Accurate Token Counting](2026-05-08-accurate-token-counting.md)                                                                  | Exact BPE token tracking, context budget accounting, and model pricing telemetry                                             | 2026-05-08  | Completed |
| [Multi-Terminal Image Support](2025-05-18-multi-terminal-image.md)                                                                | Kitty/Sixel/iTerm2 image graphics protocols and terminal preview fallbacks                                                   | 2025-05-18  | Completed |
| [Plan 15: Web Gateway Interactive Graph & DAG Visualizer](2026-10-05-gateway-web-15-graph-and-dag-visualizer.md)                  | Interactive Mermaid/SVG causal graphs, time-travel scrubber, and live task DAGs                                              | 2026-10-07  | Completed |
| [Plan 20B: Config Schema Typing & Operational Knobs](2026-10-07-config-evolution-20b-schema-typing-and-knobs.md)                  | Typed configuration schema (`network`, `permissions`, `memory`, `extra`), process atomics, and serialization round-trip      | 2026-10-07  | Completed |
| [Plan 20C: Dynamic Config Hot-Reload & IPC Mutation](2026-10-07-config-evolution-20c-hot-reload-and-ipc-mutation.md)              | Non-destructive in-memory reloads (`config.reload`) and path-based mutation (`config.set`) with confirmation gating          | 2026-10-07  | Completed |
| [Plan 20D: TypeScript Unified Config SDK & Gateway Consolidation](2026-10-07-config-evolution-20d-typescript-sdk-and-gateways.md) | Gateway SDK client config API, `/config get/set/reload` slash commands, and typed interface parity                           | 2026-10-07  | Completed |
| [Plan 20E: Hierarchical Config Scoping & Launch Flags](2026-10-07-config-evolution-20e-hierarchical-scoping-and-cli-flags.md)     | 5-tier deterministic hierarchy, allowlisted project overrides, launch flags (`--config`/`--model`/`--profile`), and env vars | 2026-10-07  | Completed |

---

## 5. Autonomous Capabilities & Runtime Tools

Built-in agent tools exposing daemon background systems, scheduling, and workspace discovery.

| Plan                                                                                                       | Scope                                                                                                 | Target Date | Status    |
| ---------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- | ----------- | --------- |
| [Plan 11: Multi-Workspace & Project Discovery Tool](2026-10-05-runtime-tools-11-project-tool.md)           | Expose `ProjectRegistry` to LLM for workspace listing, path resolution, and project registration      | 2026-10-08  | Completed |
| [Plan 12: Autonomous Cron & Reminder Tool](2026-10-05-runtime-tools-12-cron-tool.md)                       | Expose daemon `CronManager` to LLM for autonomous recurring jobs and reminders                        | 2026-10-08  | Completed |
| [Plan 13: Background Task Management Tool](2026-10-05-runtime-tools-13-task-tool.md)                       | Expose `TaskManager` to LLM for asynchronous background builds, benchmarks, and tasks                 | 2026-10-08  | Completed |
| [Plan 22: Unified Cognitive & Deliverable Search Tool](2026-10-07-runtime-tools-22-unified-search-tool.md) | Combines `MemorySearchTool` and `CatalogTool` into a unified omni-discovery tool with faceted filters | 2026-10-07  | Completed |

---

## 6. Tactical Bugfixes & Architectural Refactorings

Unnumbered operational bugfixes, runtime coherence repairs, and core architectural refactorings outside the sequential feature phases.

| Plan                                                                                                                               | Scope                                                                                                          | Target Date | Status    |
| ---------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- | ----------- | --------- |
| [Bugfix: bao-team Path & Installation Coherence](2026-10-07-bugfix-bao-team-path-and-installation-coherence.md)                    | Eliminate hardcoded repo paths across bao-team, catalog prompt layers, team SCM, skills, and launchers         | 2026-10-07  | Completed |
| [Refactor: Core Home Base Isolation & Orchestrator Doctrine](2026-10-07-refactor-core-home-isolation-and-orchestrator-doctrine.md) | Isolate Home Base CWD to scratch workspace, scope orchestrator tools, guard TeamTool dispatch, harden doctrine | 2026-10-07  | Completed |
| [Refactor: Core Dual-Persona — Personal Assistant & Engineering Director](2026-10-07-core-dual-persona-assistant-and-director.md)  | Formulate dual-persona doctrine (direct conversational assistant vs strict project team delegator)             | 2026-10-07  | Completed |

---

## 7. Distributed Fleet & Multi-Host Architecture (Phase 5)

Architectural framework for interconnecting sovereign BaoClaw daemons across physical hosts, local area networks (LAN), cloud VMs, and remote GPU/build nodes.

| Plan                                                                                                                                               | Scope                                                                                                                                                                                                  | Target Date | Status    |
| -------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------- | --------- |
| [Plan 23: Multi-Host Distributed Core & Inter-Daemon Fleet Mesh](2026-10-07-fleet-evolution-23-multi-host-distributed-core-mesh.md)                | Master Architecture: Inter-daemon mesh, LAN zero-conf discovery, cross-host agent messaging, Consent Gate, ExtractionGuard, and CAS sync                                                               | Phase 5     | Completed |
| [Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport](2026-10-12-fleet-mesh-23a-identity-and-transport.md)              | Sovereign Ed25519 identities (`ed25519-dalek`), automatic public key exchange, First-Encounter Consent Gate auto-pinning, `snow` transport, wire DLP                                                   | 2026-10-12  | Completed |
| [Plan 23B: Local Network Zero-Conf Peer Discovery & Pairing Protocol](2026-10-12-fleet-mesh-23b-lan-discovery-and-pairing.md)                      | LAN discovery via `mdns-sd` DNS-SD, automatic public key exchange, and First-Encounter Consent Gate auto-pinning to `mesh_peers.json`                                                                  | 2026-10-12  | Completed |
| [Plan 23C: Distributed Fleet Event Bus Bridge & Reactive State Federation](2026-10-12-fleet-mesh-23c-distributed-event-bus-bridge.md)              | Bridging in-memory Tokio event bus across hosts with anti-echo origin tagging, dynamic subscription filters, and zero-disk-write isolation                                                             | 2026-10-12  | Completed |
| [Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Federated Meta-Tools](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)     | Cross-box dialogue (`AgentMailbox`), Federated Meta-Tools (`RemoteToolProxy`), cognitive teachings, locality tagging (`local`/`remote`), Consent Gate (Rıza Kapısı), anti-spoofing provenance, and DLP | 2026-10-12  | Completed |
| [Plan 23E: Content-Addressed Deliverable Transfer & Federated Omni-Search](2026-10-12-fleet-mesh-23e-cas-deliverable-sync-and-federated-search.md) | Verifiable `sha2` chunked CAS deliverable streaming and tenant-isolated federated hybrid search across memory and deliverables with RRF rank fusion                                                    | 2026-10-12  | Completed |

---

## 8. Plan Archives

Detailed historical sprints and tactical refactorings are archived chronologically:

- [2026-08 Sprint Archive](archive/2026-08/) — Early daemon stabilization, CLI packaging, CI hardening, and
  session isolation.
- [2026-09 Sprint Archive](archive/2026-09/) — Panic hardening, God-file decomposition, IPC schema type-safety, and
  async IO consolidation.

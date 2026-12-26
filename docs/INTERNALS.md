# Internals (moved)

[Home](./README.md) > **Internals (moved)**

The engine internals documentation was reorganized into the [Internals](internals/README.md) namespace. Old links and `#anchor` bookmarks should start there.

## Where to go now

- [Kervan Internals: How the Engine Works](internals/workspace.md) — Rust workspace and web gateway layout.
- [Memory Mechanism](internals/memory.md) — long-term, episodic, and session memory.
- [Context Mechanism](internals/context.md) — token counting, compaction, and resume.
- [Evolution Mechanism](internals/evolution.md) — evolution file layout, thresholds, and lifecycle.
- [System Prompt Construction](internals/system-prompt.md) — how the system prompt is assembled.
- [Model Fallback Mechanism](internals/model-fallback.md) — fallback chain and error recovery.
- [MCP Client](internals/mcp-client.md) — stdio, SSE, and HTTP MCP boot flow.
- [Data Flow Summary](internals/data-flow.md) — end-to-end data flow diagrams.
- [Tool-Use Pairing & Event Delivery](internals/tool-result-hygiene.md) — tool/result pairing and terminal hand-off.
- [Tool Execution Pipeline](internals/tool-execution.md) — resolution performance, upload hardening, SSRF guard.
- [Team Artifact Deliverables](internals/team-artifacts.md) — artifact persistence pipeline.
- [Unified Catalog & Provenance Indexer](internals/catalog.md) — URNs, naming, storage, and freshness.
- [Catalog Ecosystem & DAG Scheduler](internals/catalog-ecosystem.md) — lifecycle tooling, causality, and worktrees.
- [Dynamic Configuration Hot-Reload](internals/config-hot-reload.md) — runtime mutation engine.
- [TypeScript Unified Config SDK](internals/ts-config-sdk.md) — `kervan-ipc/config` and gateway consolidation.
- [Hierarchical Configuration Scoping](internals/config-scoping.md) — scopes and launch flags.
- [Node Identity & Secure Mesh Transport](internals/mesh-transport.md) — Ed25519 identity and Noise XX transport.
- [Fleet Event Feed & Mesh Hardening](internals/mesh-fleet-surfaces.md) — event feed, mailbox, telemetry, fixture loop.
- [Workspace Trust Gate & Platform Abstraction](internals/trust-gate.md) — trust enforcement and platform layer.
- [Tool-Output Redaction & Operational Logging](internals/redaction-and-logging.md) — secret scrubbing and structured logs.
- [Bundled-Skill Installer](internals/bundled-skill-installer.md) — installer algorithm and marker schema.
- [Runtime Observability](internals/runtime-observability.md) — `sessionsList`, health, and crash artifacts.
- [Session-Registry Retention](internals/session-registry-retention.md) — archival, compaction persistence, transcript bounds.
- [File-Length Ratchet](internals/file-length-ratchet.md) — the `scripts/check-file-length.mjs` policy.
- [Fixture Schedule & Template Confinement](internals/fixture-schedule.md) — fixture scheduling rules.
- [Desktop Shell Bridge](internals/desktop-shell-bridge.md) — `kervan-desktop` IPC bridge.

## Memory maintenance cadences

The maintenance section of [Memory Mechanism](internals/memory.md)
describes both the decay/archive cadence and the opt-in deterministic
consolidation cadence (`memory.consolidation_interval_hours`), including the
report-only near-duplicate similarity rule (Jaccard >= 0.9; no merging on
similarity alone in v1).

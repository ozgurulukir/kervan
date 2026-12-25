# Internals

[Home](../README.md) > **Internals**

Engine Internals — architecture, memory, mesh, and catalog.

Pages in reading order:

1. [Kervan Internals: How the Engine Works](./workspace.md) — Rust workspace and web gateway layout.
2. [Memory Mechanism](./memory.md) — Long-term, episodic, and session memory.
3. [Context Mechanism](./context.md) — Token counting, compaction, and resume.
4. [Evolution Mechanism](./evolution.md) — Evolution file layout, thresholds, and lifecycle.
5. [System Prompt Construction](./system-prompt.md) — How the system prompt is assembled.
6. [Model Fallback Mechanism](./model-fallback.md) — Fallback chain and error recovery.
7. [MCP Client](./mcp-client.md) — stdio, SSE, and HTTP MCP boot flow.
8. [Data Flow Summary](./data-flow.md) — End-to-end data flow diagrams.
9. [Tool-Use Pairing & Event Delivery](./tool-result-hygiene.md) — Tool/result pairing and terminal hand-off.
10. [Tool Execution Pipeline](./tool-execution.md) — Resolution performance, upload hardening, SSRF guard.
11. [Team Artifact Deliverables](./team-artifacts.md) — Artifact persistence pipeline.
12. [Unified Catalog & Provenance Indexer](./catalog.md) — URNs, naming, storage, and freshness.
13. [Catalog Ecosystem & DAG Scheduler](./catalog-ecosystem.md) — Lifecycle tooling, causality, and worktrees.
14. [Dynamic Configuration Hot-Reload](./config-hot-reload.md) — Runtime mutation engine.
15. [TypeScript Unified Config SDK](./ts-config-sdk.md) — kervan-ipc/config and gateway consolidation.
16. [Hierarchical Configuration Scoping](./config-scoping.md) — Scopes and launch flags.
17. [Node Identity & Secure Mesh Transport](./mesh-transport.md) — Ed25519 identity and Noise XX transport.
18. [Fleet Event Feed & Mesh Hardening](./mesh-fleet-surfaces.md) — Event feed, mailbox, telemetry, fixture loop.
19. [Workspace Trust Gate & Platform Abstraction](./trust-gate.md) — Trust enforcement and platform layer.
20. [Tool-Output Redaction & Operational Logging](./redaction-and-logging.md) — Secret scrubbing and structured logs.
21. [Bundled-Skill Installer](./bundled-skill-installer.md) — Installer algorithm and marker schema.
22. [Runtime Observability](./runtime-observability.md) — sessionsList, health, and crash artifacts.
23. [Session-Registry Retention](./session-registry-retention.md) — Archival, compaction persistence, transcript bounds.
24. [File-Length Ratchet](./file-length-ratchet.md) — The scripts/check-file-length.mjs policy.
25. [Fixture Schedule & Template Confinement](./fixture-schedule.md) — Fixture scheduling rules.
26. [Desktop Shell Bridge](./desktop-shell-bridge.md) — kervan-desktop IPC bridge.

---

[Home](../README.md) | [Index](./README.md)

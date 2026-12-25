# Permissions

[Home](../README.md) > **Permissions**

Permission System — rules, guards, and operator consent.

Pages in reading order:

1. [Kervan Permission System](./overview.md) — Permission system entry page and contents.
2. [Architecture Overview](./architecture.md) — Components and file inventory.
3. [Core Data Structures](./data-structures.md) — PermissionMode, rules, context, and results.
4. [PermissionManager — Rule Matching Engine](./rule-engine.md) — Evaluation order and wildcard matching.
5. [PermissionGate — Async Decision Channel](./gate.md) — Async operator asks and timeouts.
6. [ToolExecutor — Execution Pipeline](./executor.md) — Execution paths and permission checks.
7. [Built-in Guards](./guards.md) — Write-path deny, dangerous commands, SSRF.
8. [Security Module](./security-module.md) — Command blocking, SSRF, and memory validation.
9. [Full Permission Check Flow](./check-flow.md) — End-to-end decision flow.
10. [Configuration: Search & Write Directories](./configuration-search-writes.md) — Out-of-cwd search and write grants.
11. [Configuration: Permissions & Teams](./configuration-teams.md) — The permissions field, team sub-agents, runtime changes.
12. [Cross-Node Consent Gate](./consent-gate.md) — Mesh inbound execution consent.
13. [Gateway Prompt Behavior](./gateway-prompts.md) — How gateways present permission asks.

---

[Home](../README.md) | [Index](./README.md)

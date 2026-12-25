# Permissions (moved)

[Home](./README.md) > **Permissions (moved)**

The permission system documentation was reorganized into the [Permissions](permissions/README.md) namespace. Old links and `#anchor` bookmarks should start there.

## Where to go now

- [Kervan Permission System](permissions/overview.md) — entry page and contents.
- [Architecture Overview](permissions/architecture.md) — components and file inventory.
- [Core Data Structures](permissions/data-structures.md) — PermissionMode, rules, context, and results.
- [PermissionManager — Rule Matching Engine](permissions/rule-engine.md) — evaluation order and wildcard matching.
- [PermissionGate — Async Decision Channel](permissions/gate.md) — async operator asks and timeouts.
- [ToolExecutor — Execution Pipeline](permissions/executor.md) — execution paths and permission checks.
- [Built-in Guards](permissions/guards.md) — write-path deny, dangerous commands, SSRF.
- [Security Module](permissions/security-module.md) — command blocking, SSRF, and memory validation.
- [Full Permission Check Flow](permissions/check-flow.md) — end-to-end decision flow.
- [Configuration: Search & Write Directories](permissions/configuration-search-writes.md) — out-of-cwd search and write grants.
- [Configuration: Permissions & Teams](permissions/configuration-teams.md) — the permissions field, team sub-agents, runtime changes.
- [Cross-Node Consent Gate](permissions/consent-gate.md) — mesh inbound execution consent.
- [Gateway Prompt Behavior](permissions/gateway-prompts.md) — how gateways present permission asks.

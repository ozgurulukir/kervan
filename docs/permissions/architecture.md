# Architecture Overview

[Home](../../README.md) > [permissions](./README.md) > **Architecture Overview**

## 1. Architecture Overview

The Kervan permission system consists of the following components (layered design):

```
┌────────────────────────────────────────────────────────────────────┐
│                         CLI (ts-ipc/cli.ts)                         │
│                Slash commands /permission, /permissions             │
│                       User interaction layer                        │
└───────────────┬────────────────────────────────────┬───────────────┘
                │ JSON-RPC                            │ PermissionRequest
                │ events                              │ events (EngineEvent)
┌───────────────▼────────────────────────────────────▼───────────────┐
│                      Daemon (main.rs)                               │
│  ┌─────────────────────┐  ┌──────────────────────────────────────┐ │
│  │   IPC Router        │  │   QueryEngine                         │ │
│  │   ClientMethod enum │  │   ┌──────────────────────────────┐   │ │
│  │   - PermissionStatus│  │   │  ToolExecutor                 │   │ │
│  │   - PermissionGrant │  │   │  execute_tool_with_permission │   │ │
│  │   - PermissionRevoke│  │   └──────────┬───────────────────┘   │ │
│  └─────────────────────┘  │              │                        │ │
│                           │  ┌───────────▼────────────┐           │ │
│                           │  │ PermissionManager      │           │ │
│                           │  │ (rules + glob match)   │           │ │
│                           │  └────────────────────────┘           │ │
│                           │  ┌────────────────────────┐           │ │
│                           │  │ PermissionGate         │           │ │
│                           │  │ (oneshot channels)     │           │ │
│                           │  └────────────────────────┘           │ │
│                           └──────────────────────────────────────┘ │
│  ┌─────────────────────────────────────────────────────────────┐  │
│  │  Built-in guards (hardcoded, not configurable)              │  │
│  │  - permissions/path_deny.rs: .env / .git / .ssh writes      │  │
│  └─────────────────────────────────────────────────────────────┘  │
│  ┌─────────────────────────────────────────────────────────────┐  │
│  │  Security module (engine/security.rs)                       │  │
│  │  - check_dangerous_command() hard blocking                  │  │
│  │  - validate_memory_content() credential leak detection      │  │
│  └─────────────────────────────────────────────────────────────┘  │
└────────────────────────────────────────────────────────────────────┘
```

### File Inventory

| File                                           | Responsibility                                                                    |
| ---------------------------------------------- | --------------------------------------------------------------------------------- |
| `kervan-core/src/permissions/manager.rs`       | `PermissionManager` + `PermissionMode` + `PermissionRule` + glob matching         |
| `kervan-core/src/permissions/gate.rs`          | `PermissionGate` (pending request queue + oneshot channel) + `PermissionDecision` |
| `kervan-core/src/tools/executor/permission.rs` | `execute_tool_with_permission` — calls PermissionManager + PermissionGate         |
| `kervan-core/src/permissions/path_deny.rs`     | Built-in write-path deny (`.env`, `.git`, `.ssh`), evaluated by the manager       |
| `kervan-core/src/engine/security.rs`           | Dangerous command blocking, SSRF protection, content validation                   |

---

Previous: [Kervan Permission System](overview.md) | [Index](./README.md) | Next: [Core Data Structures](data-structures.md)

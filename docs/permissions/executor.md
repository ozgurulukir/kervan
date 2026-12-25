# ToolExecutor — Execution Pipeline

[Home](../../README.md) > [permissions](./README.md) > **ToolExecutor — Execution Pipeline**

## 5. ToolExecutor — Execution Pipeline

**File**: `kervan-core/src/tools/executor/permission.rs`

### execute_tool_with_permission()

This is the core tool execution function, integrating PermissionManager + PermissionGate:

```
┌─────────────────────────────────────────────────────┐
│  Step 1: validate_input(&request.input)             │
│  → Invalid → return error                           │
├─────────────────────────────────────────────────────┤
│  Step 2: permission_manager.check_permission(       │
│            tool_name, input_description)             │
│                                                      │
│  → Allow  → execute directly (call_tool_and_wrap)   │
│  → Deny   → return "Permission denied"              │
│  → Ask    → enter interactive confirmation flow ──┐ │
├───────────────────────────────◄──┘                   │
│  Step 3 (Ask branch):                                │
│  a. send EngineEvent::PermissionRequest              │
│  b. PermissionGate.request(tool_use_id)              │
│  c. wait up to ask_timeout_secs                      │
│                                                      │
│  → Allow          → execute                         │
│  → AllowAlways    → add rule + execute              │
│  → Deny           → return "Permission denied by user"│
├─────────────────────────────────────────────────────┤
│  Step 4: tool.call(input, context, progress)        │
│  → maybe_persist_or_truncate(result)                │
└─────────────────────────────────────────────────────┘
```

### Two execution paths

| Function                         | Purpose                                   | Permission check method                                                                                                                                         |
| -------------------------------- | ----------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `execute_tool()`                 | Simple path (direct/batch execution)      | Checks the Tool trait's `check_permissions`; non-read-only tools hit `Ask` and are blocked Fail-Closed by default (read-only tools are allowed after a warning) |
| `execute_tool_with_permission()` | Full path (with PermissionManager + Gate) | PermissionManager → Gate interactive confirmation (auto Fail-Closed deny after ask_timeout_secs timeout, default 300 seconds)                                   |

The full path serves BOTH kinds of engines. Every `PermissionBridge`
carries an `interactive` flag: the daemon's main session builds an
interactive bridge (`interactive: true`), while headless engines that opt
into rule inheritance (team sub-agents via `teams.tool_permissions`, see
[Configuration](configuration-search-writes.md#9-configuration)) carry a headless bridge
(`PermissionBridge::headless`, `interactive: false`). On a headless
bridge the manager's rules still resolve Allow/Deny, but an uncovered Ask
fails closed **immediately** — no `PermissionRequest` event, no parking on
the gate for `ask_timeout_secs`. Pre-approved paths (allow rules, granted
search/write directories) run exactly as interactively.

---

Previous: [PermissionGate — Async Decision Channel](gate.md) | [Index](./README.md) | Next: [Built-in Guards](guards.md)

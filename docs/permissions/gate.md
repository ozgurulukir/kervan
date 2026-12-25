# PermissionGate — Async Decision Channel

[Home](../../README.md) > [permissions](./README.md) > **PermissionGate — Async Decision Channel**

## Contents

- [How it works](#how-it-works)
- [PermissionDecision](#permissiondecision)
- [Timeout mechanism](#timeout-mechanism)
- [API methods](#api-methods)

## 4. PermissionGate — Async Decision Channel

**File**: `kervan-core/src/permissions/gate.rs`

`PermissionGate` is the async communication bridge between CLI ↔ Daemon, used to handle permission requests that require user confirmation.

### How it works

```
Daemon (ToolExecutor)                     CLI
    │                                       │
    │  PermissionGate.request(tool_use_id)   │
    │  → returns oneshot::Receiver           │
    │  → blocking wait...                    │
    │                           ◄──────────│  EngineEvent::PermissionRequest
    │                           (IPC event) │  show confirmation prompt to user
    │                                       │
    │                           ◄──────────│  PermissionResponse { decision }
    │  PermissionGate.respond(tool_use_id,  │  (allow/deny/allow_always)
    │    decision)                           │
    │  → oneshot::Sender.send(decision)      │
    │  ← oneshot::Receiver gets decision     │
    │  → continue execution or deny          │
```

### PermissionDecision

```rust
pub enum PermissionDecision {
    Allow,                  // Allow this once
    Deny,                   // Deny
    AllowAlways {           // Allow permanently (added to allow rules)
        rule: Option<String>,
    },
}
```

### Timeout mechanism

`ToolExecutor` waits for the user's decision inside `execute_tool_with_permission`; on timeout it automatically denies.
The timeout comes from the `permissions.ask_timeout_secs` config (default **300 seconds**, allowed range 5–3600 seconds).
The executor reads it live from the shared PermissionManager on every prompt, so changes take effect immediately:

```rust
let decision = match tokio::time::timeout(ask_timeout, rx).await {
    Ok(Ok(decision)) => decision,
    Ok(Err(_)) => PermissionDecision::Deny,  // channel closed → deny
    Err(_) => PermissionDecision::Deny,      // timeout → auto-deny
};
```

A timed-out or channel-closed prompt is also **retired** via `PermissionGate::cancel`
(session, tool-use id): the pending entry is removed instead of leaking forever, and
a late operator response finds no stale prompt to land on (#636).

### API methods

| Method                                                 | Description                                                  |
| ------------------------------------------------------ | ------------------------------------------------------------ |
| `new()`                                                | Create an empty gate                                         |
| `request(tool_use_id) -> Receiver<PermissionDecision>` | Register a pending request, return the wait channel          |
| `respond(tool_use_id, decision) -> bool`               | Submit the user's decision, returns whether it was delivered |
| `pending_count() -> usize`                             | Current number of pending requests                           |

---

Previous: [PermissionManager — Rule Matching Engine](rule-engine.md) | [Index](./README.md) | Next: [ToolExecutor — Execution Pipeline](executor.md)

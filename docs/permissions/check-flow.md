# Full Permission Check Flow

[Home](../../README.md) > [permissions](./README.md) > **Full Permission Check Flow**

## 8. Full Permission Check Flow

```
User sends message → LLM returns tool_use
       │
       ▼
┌──────────────────────────┐
│ ToolExecutor             │
│ .execute_tool_with_perm  │
└──────────┬───────────────┘
           │
     ┌─────▼─────┐
     │ validate  │──invalid──► return error
     └─────┬─────┘
           │ ok
     ┌─────▼──────────────────┐
     │ PermissionManager      │
     │ .check_permission()    │
     └─────┬──────┬──────┬────┘
           │      │      │
      Allow│   Ask│   Deny│
           │      │      │
           │      │  ┌───▼──────────────┐
           │      │  │ return "Denied"  │
           │      │  └──────────────────┘
           │  ┌───▼──────────────────────┐
           │  │ EngineEvent::Permission  │
           │  │ Request → CLI            │
           │  ├──────────────────────────┤
           │  │ PermissionGate.request() │
           │  │ wait ask_timeout_secs    │
           │  └───┬──────────┬──────┬─────┘
           │      │          │      │
           │   Allow    AllowAlways Deny
           │      │          │      │
           │      │    ┌─────▼──────────┐
           │      │    │ add_allow_rule │
           │      │    └─────┬──────────┘
           │      │          │
     ┌─────▼──────▼──────────▼──┐
     │ call_tool_and_wrap()     │
     │  tool.call(input, ctx)   │
     │  → maybe_persist/truncate│
     └──────────────────────────┘
```

---

Previous: [Security Module](security-module.md) | [Index](./README.md) | Next: [Configuration: Search & Write Directories](configuration-search-writes.md)

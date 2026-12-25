# Core Data Structures

[Home](../../README.md) > [permissions](./README.md) > **Core Data Structures**

## Contents

- [2. Core Data Structures](#2-core-data-structures)
- [PermissionMode](#permissionmode)
- [PermissionRule](#permissionrule)
- [ToolPermissionContext](#toolpermissioncontext)
- [PermissionResult](#permissionresult)

## 2. Core Data Structures

### PermissionMode

```rust
pub enum PermissionMode {
    Default,            // Default mode: tools not matching an allow rule → Ask
    Plan,               // Plan mode: read-only tools auto-Allow, everything else Ask
    BypassPermissions,  // Bypass mode: all non-deny tools auto-Allow
}
```

| Mode              | Read operations                    | Writes | deny rules        |
| ----------------- | ---------------------------------- | ------ | ----------------- |
| Default           | Ask (unless an allow rule matches) | Ask    | ✅ enforced block |
| Plan              | Allow (Read/Grep/Glob/Search)      | Ask    | ✅ enforced block |
| BypassPermissions | Allow                              | Allow  | ✅ enforced block |

### PermissionRule

```rust
pub struct PermissionRule {
    pub tool_name: String,        // Tool name (case-insensitive)
    pub rule_content: Option<String>,  // glob pattern, e.g. "rm -rf *"; None = match any input
}
```

### ToolPermissionContext

```rust
pub struct ToolPermissionContext {
    pub mode: PermissionMode,
    pub additional_search_dirs: Vec<String>,  // dirs Glob/Grep may search beyond cwd
    pub always_allow_rules: ToolPermissionRulesBySource,  // HashMap<source, Vec<PermissionRule>>
    pub always_deny_rules: ToolPermissionRulesBySource,
    pub always_ask_rules: ToolPermissionRulesBySource,
    pub auto_allow_channels: HashMap<String, bool>,  // missing key = ON
    pub ask_timeout_secs: u64,                       // default 300
    pub persist_grants: bool,                        // default true
}
```

**Rules are grouped by source**, where `source` can be `"builtin"`, `"user"`, `"config"`, etc. Checks iterate over the rules from all sources.

### PermissionResult

```rust
pub enum PermissionResult {
    Allow,
    Ask { message: String },
    Deny { message: String },
}
```

---

Previous: [Architecture Overview](architecture.md) | [Index](./README.md) | Next: [PermissionManager — Rule Matching Engine](rule-engine.md)

# PermissionManager — Rule Matching Engine

[Home](../../README.md) > [permissions](./README.md) > **PermissionManager — Rule Matching Engine**

## Contents

- [API methods](#api-methods)

## 3. PermissionManager — Rule Matching Engine

**File**: `kervan-core/src/permissions/manager.rs`

### check_permission() evaluation order

`check_permission(tool_name, input_description)` is evaluated in the following order (short-circuits on return):

```
Step 0: built-in write-path deny (see section 6; unconditional)
  → protected path (.env / .git / .ssh) → return Deny
  → state-root AGENTS.md / config.json (#1097, when armed) → return Deny

Step 1: deny rule check (highest priority of the configured rules)
  → match → return Deny

Step 2: headless toolbelt overlay (runtime seeds, headless only)
  → match → return Allow

Step 3: allow rule check
  → match → return Allow

Step 4: ask rule check
  → match → return Ask

Step 5: BypassPermissions mode
  → return Allow (deny and ask rules above still win)

Step 6: Plan mode
  → tools declaring `is_read_only` → Allow
  → everything else → Ask

Step 7: default → Ask
```

**Key design**: the built-in path deny and the configured deny rules are
checked first, and ask rules are checked before BypassPermissions, so neither a
bypass mode nor a broad allow rule can skip a deny or a configured ask. The
built-in path deny runs ahead of _everything_, including the headless toolbelt
overlay and an all-inputs "Always allow" rule. In Plan mode the decision uses the tool's
declared `is_read_only` property, never a substring of its name.

**Shell chaining**: an allow or ask rule whose content is a glob may only
authorize the first shell segment. A command containing `;`, `&`, `|`, `$(...)`,
backticks, process substitution, redirection (`>`, `<`), brace expansion,
escaping, or a newline does not match the rule and falls through to the ask
path. The only exception is an exact allow-always grant: it records the full
serialized input the operator saw in the prompt, and that exact input is
honored even when it chains. Deny rules are unrestricted, so a compound
command cannot hide a denied operation.

### glob_matches() — wildcard matching

Implements `*` wildcard matching with dynamic programming:

- `*` matches any-length character sequence (including the empty string)
- Matching is case-insensitive
- Examples:
  - `"git *"` matches `"git push origin main"`
  - `"rm -rf *"` matches `"rm -rf /tmp/build"`
  - `"*"` matches any string

### matches_rule() — single-rule matching

```rust
fn matches_rule(rule: &PermissionRule, tool_name: &str, input_description: Option<&str>) -> bool {
    // 1. Case-insensitive tool name match
    if !rule.tool_name.eq_ignore_ascii_case(tool_name) { return false; }

    // 2. If the rule has a content pattern, the input description must match the glob
    match (&rule.rule_content, input_description) {
        (Some(pattern), Some(desc)) => glob_matches(pattern, desc),
        (Some(_), None) => false,  // has pattern but no input description → no match
        (None, _) => true,          // no pattern → match any input
    }
}
```

Three details the snippet simplifies:

- An absent `rule_content`, or one that equals the tool name (case-insensitive),
  matches **every invocation of that tool**. Interactive "Always allow"
  decisions produce one of three grants, derived server-side in
  `kervan-core/src/tools/allow_always.rs` - never taken from the wire as-is:
  - **whole-tool** when the surface echoes the prompted tool name, which is the
    "always allow this tool" every surface offers (CLI `[a]`, gateways).
    The echo is verified against the tool the prompt was about, so a rule naming
    another tool, or `"*"`, is ignored (#442) and the grant falls back to the
    input scope below. Stored as a rule with no `rule_content`.
  - **exact-input** otherwise: the approved input's serialized JSON, which
    re-approves byte-identical invocations only.
  - **nothing** when even that is unsafe - the input carries `*` or `?`, or is
    the null literal - so the approval covers the single call (#872). This arm
    exists because `rule_content: None` is the whole-tool grant above, not a
    "persist no rule" value: recording it for an unscopable input granted every
    future invocation of the tool.
- The glob is matched against the tool's full serialized input JSON
  (`serde_json::to_string(&request.input)`), not a human-readable description —
  unless the tool declares a canonical `permission_field()`, in which case
  allow/ask/headless rules scope to that field's value only (deny rules stay
  unrestricted). `Shell` declares `command`, so a rule written as the plain
  command (`git status`) or a plain-command glob (`git *`) matches the
  `command` field; an exact interactive grant still re-approves the
  byte-identical serialized input.

### API methods

| Method                                                        | Description                    |
| ------------------------------------------------------------- | ------------------------------ |
| `new(context: ToolPermissionContext)`                         | Create the manager             |
| `check_permission(tool_name, input_desc) -> PermissionResult` | Core check method              |
| `update_context(FnOnce(&mut ctx))`                            | Update the context via closure |
| `get_context() -> ToolPermissionContext`                      | Get a context snapshot         |
| `add_allow_always_rule(source, tool_name, rule_content)`      | Add an allow rule              |
| `path_deny::denied_write_target(tool, input)`                 | Built-in path deny (step 0)    |

---

Previous: [Core Data Structures](data-structures.md) | [Index](./README.md) | Next: [PermissionGate — Async Decision Channel](gate.md)

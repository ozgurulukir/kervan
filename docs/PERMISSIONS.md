# Kervan Permission System

This document describes Kervan's tool execution permission control mechanism, including architecture, data structures, checking flow, and configuration.

## Table of Contents

1. [Architecture Overview](#1-architecture-overview)
2. [Core Data Structures](#2-core-data-structures)
3. [PermissionManager — Rule Matching Engine](#3-permissionmanager--rule-matching-engine)
4. [PermissionGate — Async Decision Channel](#4-permissiongate--async-decision-channel)
5. [ToolExecutor — Execution Pipeline](#5-toolexecutor--execution-pipeline)
6. [Built-in Guards — Live Path Deny, Command, and Fetch Checks](#6-built-in-guards--live-path-deny-command-and-fetch-checks)
7. [Security Module — Dangerous Command Blocking](#7-security-module--dangerous-command-blocking)
8. [Full Permission Check Flow](#8-full-permission-check-flow)
9. [Configuration](#9-configuration)
10. [Cross-Node Consent Gate — Mesh Inbound Executions](#10-cross-node-consent-gate--mesh-inbound-executions)

---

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
  (`serde_json::to_string(&request.input)`), not a human-readable description.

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
[Configuration](#9-configuration)) carry a headless bridge
(`PermissionBridge::headless`, `interactive: false`). On a headless
bridge the manager's rules still resolve Allow/Deny, but an uncovered Ask
fails closed **immediately** — no `PermissionRequest` event, no parking on
the gate for `ask_timeout_secs`. Pre-approved paths (allow rules, granted
search/write directories) run exactly as interactively.

---

## 6. Built-in Guards — Live Path Deny, Command, and Fetch Checks

There is exactly **one** permission engine: `PermissionManager` (section 3),
reached from `execute_tool_with_permission` (section 5). An earlier second
engine under `engine/permission_gate/` was never constructed and was deleted in
#636; a rule added there could not have had any effect, so its advertised
auto-denies were never a guarantee. What actually protects the credentials is a
small set of hardcoded guards, each on the live path:

| Guard                                        | Where it runs                                                        | Overridable? |
| -------------------------------------------- | -------------------------------------------------------------------- | ------------ |
| Write-path deny (`.env`, `.git`, `.ssh`)     | `permissions/path_deny.rs`, evaluated as step 0 of the manager       | No           |
| State-root `AGENTS.md`/`config.json` (#1097) | `permissions/path_deny.rs` anchored predicate, step 0 of the manager | No           |
| Dangerous-command blocking                   | `engine/security.rs` `check_dangerous_command()`, from `BashTool`    | No           |
| Outbound fetch SSRF guard                    | `net_guard.rs`, on every `WebFetch`/template/image download          | No           |
| Interactive prompt + timeout                 | `permissions/gate.rs` `PermissionGate`, from the executor ask branch | —            |

### 6.1 Write-path deny — `.env`, `.git`, `.ssh`

**File**: `kervan-core/src/permissions/path_deny.rs`

`FileWrite`, `FileEdit` and `NotebookEditTool` carry a target path in their
input (`file_path` / `notebook_path`). `denied_write_target()` inspects that
path **lexically** — split into components on `/` and `\`, `.` dropped and
`..` applied — and then **canonically**: the existing prefix is resolved
through symlinks (ancestors for a not-yet-created tail) and the canonical
target is re-checked, so a symlink inside a granted prefix cannot smuggle
a write into a protected location. It denies writes to:

| Protected target                               | Rule                                                                                                                                                 |
| ---------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `.env` credential files                        | file name ends in `.env` (`prod.env`), or is `.env`/`.env.<variant>`                                                                                 |
| `.envrc` and credential backups                | `.envrc` (any prefix), and credential files under a backup suffix (`.bak`, `.backup`, `.old`, `.orig`, `.save`, `~` — `prod.env.bak`, `.env.local~`) |
| Trailing dot/space spellings                   | trailing `.`/` ` stripped per component (Windows ignores them): `.env.`, `.git `, `.ssh.` deny like their clean spellings                            |
| `.env` placeholder templates                   | **allowed** for `.env.example`, `.env.sample`, `.env.template`, `.env.dist` (backups of templates stay allowed too)                                  |
| the `.git` directory (metadata, hooks)         | any path component is exactly `.git`                                                                                                                 |
| the `.ssh` directory (keys, `authorized_keys`) | any path component is exactly `.ssh`                                                                                                                 |

The verdict is **Deny**, not Ask, and it is evaluated as step 0 of
`check_permission_with_read_only` — before the configured deny rules, the
headless toolbelt overlay, the allow rules, the ask rules and the
`BypassPermissions` short-circuit. Nothing widens it: not an all-inputs
"Always allow" rule, not a headless team bridge, not bypass mode. A denial is
an ordinary tool error whose message names the path, why it is protected, and
what to do instead (write a template, or have the operator edit the file).

Deliberate consequences:

- `.git/hooks/*` writes are refused as well. Installing a hook is an operator
  action (or `git config core.hooksPath`), not an agent deliverable.
- A **symlink** pointing into a protected directory is caught on the
  canonical target (existing ancestors resolved, a non-existent tail
  rejoined verbatim), and the tools' own `resolve_and_validate_path`
  re-checks the same deny when a covering grant would otherwise admit a
  symlinked spelling by rewriting it to its canonical target. The deny
  is an additional floor, not the whole boundary: a relative spelling is
  canonicalized against the daemon process directory, so the tool-level
  resolution (which knows the session cwd) remains the guard there.
- Shell writes are out of scope: `Shell` (aliases `Bash`/`sh`/`pwsh`) takes a command, not a path, so
  `echo x > .env` is not path-inspected. `check_dangerous_command()` (section
  7.1) is the shell-level gate, and it does not enumerate these files.
  The sandbox narrows this gap for the state root: a sandboxed shell no
  longer receives the whole state root read-write (only the working
  directory RW and the state `skills` dir RO, with the backend's own
  tmp), so `config.json` and the mesh identity are not shell-writable
  through the sandbox. Credential files inside the working directory
  remain shell-writable — that residual is documented, not solved.
- Unknown tools (MCP bridges, remote proxies) declare no path field, so the
  predicate cannot inspect them. Remote execution of a write on a peer node
  also bypasses the local manager entirely (that is the consent-gate gap
  tracked in #636, not a rule gap).

#### State-root instruction/config files (#1097) — decision

`~/.kervan/AGENTS.md` (the user-level global instruction layer, #1095) loads
unconditionally into every session, and the state root sits inside the seeded
`GrantedWriteDirs` boundary — so an agent that can write the state root can
persist instructions across all future projects (and rewriting `config.json`
is strictly worse: it rewrites permissions themselves).

**Decision: deny agent writes to exactly those two files, anchored at the
resolved state root, evaluated at step 0 beside the built-in path deny.**
`PermissionManager` carries a runtime-only `state_root_protected` root armed
by daemon startup (`brand_home::home_opt()`); headless children derived via
`headless_toolbelt_child` inherit it. The predicate
(`path_deny::is_protected_state_root_file`) compares lexical components
(`.`/`..` resolved textually, case-insensitive, trailing dot/space
stripped) against `<root>/AGENTS.md` and `<root>/config.json` only, and
then re-checks the canonical target against the canonical root, so a
symlink inside a granted prefix pointing at either file is denied too.

Alternatives considered and rejected:

- **Extending the purely lexical deny by basename** (deny every
  `AGENTS.md`/`config.json`): a project `AGENTS.md` is a legitimate,
  everyday deliverable; banning it everywhere would break normal work to
  protect one directory. The anchor (the resolved root) is the one
  rooted input the predicate needs; the canonical arm resolves symlinks
  against the live filesystem for the target spelling.
- **Carving the files (or the whole root) out of the seeded write
  boundary**: the boundary is directory-granular (`GrantedWriteDirs`
  holds directories), the state root legitimately receives agent writes
  (sessions, memory, scratch), and interactive grants confer whole
  directories — a carve-out would either deny too much or reopen on the
  first grant. The files stay inside the boundary; the step-0 deny is
  the protection, and it cannot be widened by rules, grants, headless
  overlays, or `BypassPermissions`.

Legitimate-workflow cost, stated plainly: an operator who wants an agent
to edit their own `~/.kervan/AGENTS.md` or `config.json` must do it
directly (or ask the agent to write the content to a project file and
copy it over). The denial message says exactly that and points at the
project's own `AGENTS.md` for project-scoped instructions. Shell writes
remain out of scope for the same reason as §6.1 (`check_dangerous_command`
is the shell gate); the sandbox no longer mounts the state root RW (see
§6.1), and a symlink inside the boundary pointing at the protected files
is denied on its canonical target at step 0 as well as re-checked by the
write tools' `resolve_and_validate_path` grant rewrite.

### 6.2 Dangerous commands, SSRF, and the prompt flow

- **Dangerous commands** — `engine/security.rs::check_dangerous_command()` is
  called by `BashTool` on every invocation and hard-blocks the blocklist in
  section 7.1 before any permission decision.
- **SSRF** — `net_guard.rs` validates every outbound fetch (section 7.2).
- **Interactive prompt** — an `Ask` verdict becomes
  `EngineEvent::PermissionRequest`; the executor registers a
  `PermissionGate` request keyed by `(session_id, tool_use_id)` and waits up to
  `permissions.ask_timeout_secs` for `permissionResponse`, denying on timeout
  or channel close (section 4). A headless bridge fails an uncovered `Ask`
  closed immediately instead of waiting.

---

## 7. Security Module — Dangerous Command Blocking

**File**: `kervan-core/src/engine/security.rs`

The Security module provides three additional layers of protection (independent of PermissionManager):

### 7.1 Dangerous command blocking — `check_dangerous_command()`

A hardcoded blocklist of dangerous commands (substring match, case-insensitive):

- `rm -rf /*` / `rm -rf /` — recursive root deletion
- `:(){ :|:& };:` — fork bomb
- `dd if=` / `of=/dev/sd*` — block device writes
- `mkfs` — filesystem formatting
- `chmod 777 /` / `chmod -r 777 /` — world-writable root
- `> /etc/passwd` / `> /etc/shadow` — overwrite auth files
- `shutdown` / `reboot` / `poweroff` / `halt` — system power operations
- `> /dev/sda*` / `> /dev/nvme*` — direct block device writes

### 7.2 SSRF protection — `net_guard`

Outbound fetch SSRF protection lives in `kervan-core/src/net_guard.rs` (shared by `WebFetchTool`, template URL import, and image download): only `http(s)` URLs without embedded credentials are fetchable, hosts resolving into loopback/private/link-local/reserved ranges — including IPv6 transition prefixes wrapping an IPv4 address (6to4, NAT64, Teredo) — are rejected, every redirect hop is re-validated, and response bodies are streamed under a byte cap. See the "Outbound Fetch SSRF Guard" section in `INTERNALS.md`.

### 7.3 Memory content validation — `validate_memory_content()`

Detects the following and refuses to write to long-term memory:

- **Credential leaks**: `sk-*`, `ghp_*`, `AKIA*`, `xox[bpas]-*`, `Bearer *`
- **Invisible Unicode**: zero-width space `\u200B`, BOM `\uFEFF`, RTL override `\u202E`, etc.
- **Prompt injection**: phrases like "ignore previous instructions"

---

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

## 9. Configuration

### Glob/Grep out-of-cwd searches (`additional_search_dirs`)

The Glob and Grep tools can only read inside the project cwd **plus** the
directories in `permissions.additional_search_dirs` (and the default
`~/.kervan`, mirroring the file tools). A search targeting any other
directory triggers an interactive permission prompt showing the requested
path; the user can **allow** it for that single call, or **always allow**,
which adds the directory to `additional_search_dirs` (live immediately, and
persisted to config when `persist_grants` is on). Other channels' "always
allow" buttons map to the same directory-scoped grant — never a whole-tool
opening. Headless contexts (cron, sub-agents) have no one to ask: they get
cwd + config dirs only, and anything else fails closed as before.

### FileWrite/FileEdit out-of-cwd writes (`additional_write_dirs`)

The write twin of the search flow above. The file-write tools can only write
inside the project cwd **plus** `permissions.additional_write_dirs` (and the
default `~/.kervan` state root, **plus the OS temp dir** — `std::env::temp_dir()`
is seeded into the write boundary at startup so agent scratch writes need no
grant; `permissions.allow_temp_scratch_writes`, default `true`, gates the seed
and `false` restores the cwd + state-root boundary exactly. The seed is
startup-time: flipping the knob takes effect on the next restart, and the
always-on temp grant never covers reads). The temp root is a shared
namespace on multi-user hosts (e.g. `/tmp` on Linux is world-writable):
the tools re-validate symlink escapes at call time, but scratch-file
confidentiality follows the temp dir's own permissions, and a
check-to-open race against another local user's pre-created symlink
cannot be fully closed — set the knob `false` on shared hosts where
that matters). A write to any other path used to be
a trap: the
permission layer asked, the user allowed, and the tool's path validator then
rejected the path anyway. Now a write whose target falls outside the boundary
triggers a prompt that carries the resolved target path (the `target_path`
field on the `permission_request` event; every gateway renders it, e.g.
`Target: /tmp/x (outside project dirs)`):

- **Allow** grants that exact target for the single call (one-shot, removed
  when the call finishes).
- **Always allow** grants the target **itself** — recorded live in
  `additional_write_dirs` and persisted to config when `persist_grants` is
  on. The prompt's `target_path` names exactly what gets granted: approving
  one file never widens to its parent directory (a directory is granted
  wholesale only when the target itself is a directory). Never the whole
  tool.
- Whole-tool allow rules (`FileWrite → *`) still skip the prompt but can
  **never** extend the write boundary: without an interactive grant the
  validator rejects the path as before.
- Write grants live in a list **distinct** from `additional_search_dirs`
  (`GrantedWriteDirs`), so a read grant can never widen the write boundary,
  and the tools re-run the full validation (including the symlink-escape
  check) at call time. Headless contexts stay cwd + seeded roots only — the
  state root and the temp scratch root (#1082) are the out-of-cwd targets
  they can write without a grant.
- `NotebookEdit` is wired into the same write flow (`notebook_path` input,
  grants from `GrantedWriteDirs`).
- `FileRead` is wired into the read flow: an out-of-boundary read prompts
  like a Glob/Grep search — **Allow** grants the file for the call,
  **Always allow** grants the exact file path into `additional_search_dirs`
  (siblings keep prompting; issue #417: the grant is never widened to the
  parent directory). Known gap: in `Plan` mode FileRead matches the
  read-only name heuristic and takes the direct path, so out-of-cwd reads
  still fail silently there (pre-existing; by design of Plan-mode
  read-only auto-allow).

### The permissions field in ~/.kervan/config.json

```json
{
  "permissions": {
    "mode": "Default",
    "additional_search_dirs": ["/opt/shared-data"],
    "additional_write_dirs": ["/tmp/build-output"],
    "always_allow_rules": {
      "builtin": [
        { "tool_name": "Read", "rule_content": null },
        // `Shell` is canonical; existing `Bash`/`sh`/`pwsh` rules keep
        // matching after the rename (#870).
        { "tool_name": "Shell", "rule_content": "git status" },
        { "tool_name": "Shell", "rule_content": "git diff *" }
      ]
    },
    "always_deny_rules": {
      "builtin": [
        { "tool_name": "Shell", "rule_content": "rm -rf *" },
        { "tool_name": "Shell", "rule_content": "sudo *" }
      ]
    },
    "always_ask_rules": {
      "builtin": [{ "tool_name": "Shell", "rule_content": "*" }]
    },
    "auto_allow_channels": { "web": true },
    "ask_timeout_secs": 300,
    "persist_grants": true
  }
}
```

`mode` is case-sensitive and must be exactly one of `Default`, `Plan`,
`BypassPermissions` (legacy `"Auto"` falls back to `Default` with a warning). Any
other value causes the whole `permissions` block to be ignored at daemon startup.

### Team sub-agents (`teams.tool_permissions`)

Team sub-agents (kervan-team workers) run headless: nothing can answer a
prompt for them. Under the default `read_only` policy they do not consult
the permission state at all, so every mutating tool is denied even when an
allow rule covers it. Setting the knob changes how sub-agent tool calls
resolve:

- `"read_only"` (default) — fail-closed as before; read-only tools work.
- `"inherit"` — sub-agents share the daemon's **live** permission state:
  `always_allow_rules` / `always_deny_rules` and the granted search/write
  directories (including mid-session "Always allow" grants). Uncovered
  calls are denied immediately with a hint pointing at this knob — never a
  300-second stall.

  **Headless toolbelt seeds (#164):** a headless engine cannot answer an
  Ask, so a tool its harness _mandates_ was denied 100% of the time when no
  interactive grant had ever covered it (the tool shipped after daemon
  startup; `inherit` mirrors recorded rules only). When the fixture loop is
  enabled (`fixtures.enabled`), the toolbelt names declared by the loaded
  fixtures are collected at startup and seeded as runtime-only allow rules
  on the sub-agents' headless manager — but only for tools on the
  headless-safe list (currently `mailbox`, which carries its own security
  stack by design: per-field WireScrubber DLP, a receiver-side tier gate,
  and the 256 KiB message cap). A fixture declaring `mailbox` therefore
  gets its `send` leg resolved to Allow instead of an instant fail-closed
  deny. The seeds are narrow by construction: tool-name-scoped (never a
  wildcard), never extended to toolbelt names outside the safe list, never
  applied to the interactive session (it still prompts), never persisted to
  `config.json`, and always subordinate to deny rules. With the fixture
  loop disabled, or when no fixture declares the tool, nothing is seeded
  and headless behavior is exactly the pre-seed fail-closed default. The
  seed is scoped to the headless surface, not to individual runs: while a
  fixture declares `mailbox`, a sub-agent run whose allowlist excludes the
  tool still gains nothing (the tool is filtered out of its snapshot), but
  an _unrestricted_ headless run (no `allowed_tools`) can reach the seeded
  tool ungated.

- `"bypass"` — everything not matched by a deny or ask rule is allowed;
  `always_ask` rules still apply (ask is checked before bypass). The snapshot is taken at daemon startup
  and never flips the interactive session's own mode. Being a copy, it does
  not see runtime rule changes — mid-session grants and denies reach team
  workers only in `inherit` mode. The out-of-cwd write boundary
  (`additional_write_dirs`, plus the default temp scratch seed) still
  applies at the tools' validators.

```json
{
  "teams": {
    "tool_permissions": "inherit"
  }
}
```

The knob lives in the `teams` config section (not `extra["permissions"]`)
and is read at daemon startup only. Evolution review nudges remain
interactive-only: a headless bridge resolves tool rules but never consumes
the user's pending review.

**Worktree-scoped runtime grants (`teams.auto_grant_worktree_root`, #1332):**
a sub-agent whose cwd is its own worktree — in team dispatch that is an
isolated local worktree, i.e. an agent cwd that differs canonically from
the team's launch cwd — can be given that worktree as its permission scope. Off by default; when `true` AND `tool_permissions` is
`inherit` or `bypass`, the agent's headless bridge is derived per agent
(`PermissionBridge::for_worktree_root`) with **fresh** grant cells holding a
copy of the inherited lists plus the canonical worktree root in both the
search and the write bucket. Inside that root the built-in file tools
(`FileRead`, `FileWrite`, `FileEdit`, `Glob`, `Grep`, `NotebookEditTool`)
run without a prompt, so a sub-agent never has to fall back to a shell for
edits in its own checkout. The grant is per-agent and runtime-only: the
daemon-wide grant lists and `config.json` are never modified, the
interactive session and sibling agents gain nothing, and dropping the
agent's engine drops the grant. Everything else still decides first: step-0
`path_deny` (`.env`, `.git`, `.ssh`), state-root instruction/config
protection, deny rules, explicit `always_ask_rules` (a fall-through Ask only
proceeds inside the scope; an operator-configured ask rule still fails
closed headless), and the tools' own `..`/symlink containment. Paths outside
the worktree stay denied, `Bash` and other non-path mutating tools keep
failing closed on a fall-through Ask, and `read_only` never creates a scoped
bridge. The fall-through write allowance is keyed on the built-in `Tool`
instance (`is_builtin_write_path_tool`), never on the tool name, so MCP
tools, remote proxies and alias-registered look-alikes named `FileWrite`
still fail closed; a remote-dispatched agent (its worktree lives on the
peer host, so its local cwd stays the launch cwd) is never scoped either.
Headless denials name the scoped root so a model knows its real
boundary. The key is privileged for `config.set` (`confirm: true`) and is
not project-overridable.

**Scope (#1087):** the same headless bridge governs every headless engine
built from the kit — team sub-agents, background tasks (`TaskTool`
starts and their `on_completion` wake follow-ups), and the shared
cron/wake runner. Under `bypass`, unattended cron/wake prompts therefore
run mutating tools allow-by-default (deny rules and `path_deny` still
win; an Ask no rule covers still fails closed immediately). Under the
default `read_only` kits no bridge is carried, so default behavior is
unchanged.

### Runtime modification

Via IPC methods or slash commands:

- `/permission status` — view engine-level rule status
- `/permission grant <tool> <action> <target> [--permanent]` — grant
- `/permission revoke <tool> <action> <target>` — revoke
- `/permissions` — view the PermissionManager context (mode + the three rule kinds)
- `/permissions mode <default|plan|bypass>` — switch permission mode (an
  unsupported value, including the retired `auto`, is refused with `-32602`)
- `/permissions allow <tool> [glob]` — add an allow rule
- `/permissions deny <tool> [glob]` — add a deny rule
- `/permissions ask <tool> [glob]` — add an ask rule
- `/permissions timeout <5-3600>` — set the prompt timeout (seconds, takes effect immediately)
- `/permissions persist <on|off>` — toggle whether allow-always rules are written to config
- `/permissions remove <allow|deny|ask> <tool> [glob]` — remove a rule (`*` wildcards allowed)

### Backward compatibility

- When the `permissions` field is absent from `config.json`, defaults are used (mode=Default, empty rules)
- `KervanConfig` preserves unknown fields via `#[serde(flatten)] extra`, ensuring forward compatibility

## 10. Cross-Node Consent Gate — Mesh Inbound Executions

**Files**: `kervan-core/src/permissions/distributed_gate.rs`, `kervan-core/src/mesh/router.rs`

The local `PermissionManager` covers tools executed by the daemon's own
sessions. Tools executed **on behalf of a remote peer** (mesh Stream 0x05
meta-tool calls) cross a node boundary and get their own approval gate:
`DistributedConsentGate`, installed on the stream router at daemon startup.

### Policy

- **Read-only** inbound tools run without prompting.
- **Mutating or destructive** inbound tools (everything else, classified per
  registered tool via `MeshWorker::consent_risk`) suspend and raise an
  operator consent request. Fails closed: rejection or the **120 s** ceiling
  denies the call; no gate installed also refuses elevated calls.
- The sanctioned `subagent_task` dispatch channel is **exempt**: it already
  carries its own guard stack (Director-tier floor, tenant boundary, worktree
  containment, prompt sanitization, headless fail-closed permissions), and
  interactive gating would strand unattended cross-host team runs.

### Operator surface

Pending consent requests are listed in `meshStatus` as `pending_tool_consents`
(request id, originating peer, tool, summary, risk tier) and decided with the
existing `meshApproveConsent` / `meshRejectConsent` RPCs — a tool-consent
request is matched by exact request id or by an unambiguous node identifier
(ambiguous matches are refused with the candidate ids, per the #412
discipline). Note the identifier precedence: an identifier that matches both a
pending tool consent and a pairing candidate resolves the tool consent first —
re-run the command for the pairing. Pending consents are capped per
originating peer, and the elevated-request wait runs outside the inbound
execution concurrency budget, so an unanswered consent cannot pin an execution
slot.

The shipped operator surface approves **once** (`AllowOnce`). The gate also
supports session-scoped approval (`AllowSession`, cached per executing
node + tool), which the interactive path does not expose yet.

## Gateway prompt behavior

Non-CLI channels answer Ask prompts in-channel, all via the
`permissionResponse` RPC over a control connection:

- **Telegram** — HTML prompt with inline buttons (Allow / Always / Deny);
  text replies `y|yes|allow`, `a|always`, `n|no|deny` also accepted.
- **Feishu** — interactive card sent via `lark-cli` (button clicks arrive as
  `card.action.trigger` events); falls back to plain-text keyword replies when
  the installed lark-cli cannot send cards.
- **WhatsApp** — `yes`/`no` text replies; the pending request auto-expires and
  denies after 60 seconds.
- **Web** — in-browser dialog.
- **CLI** — inline `y/a/n` prompt on the main readline interface.

## See also

- [Multi-agent teams](TEAMS.md)
- [Configuration reference](CONFIGURATION.md)
- [Engine internals](INTERNALS.md)
- [Usage guide](USAGE.md)

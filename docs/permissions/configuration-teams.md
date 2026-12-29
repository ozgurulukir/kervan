# Configuration: Permissions & Teams

[Home](../../README.md) > [permissions](./README.md) > **Configuration: Permissions & Teams**

## Contents

- [The permissions field in ~/.kervan/config.json](#the-permissions-field-in-kervanconfigjson)
- [Runtime modification](#runtime-modification)
- [Backward compatibility](#backward-compatibility)

## The permissions field in ~/.kervan/config.json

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

## Team sub-agents (`teams.tool_permissions`)

Team sub-agents (kervan-team workers) run headless: nothing can answer a
prompt for them. Under the default `read_only` policy they carry a
live-context read-only bridge: `always_deny_rules` and `always_ask_rules`
are evaluated for every tool (read-only ones included), while
`always_allow_rules` are ignored — so every mutating tool is denied even
when an allow rule covers it (a fall-through Ask whose out-of-cwd target
is already in a granted directory still proceeds directly), and an
uncovered call fails closed instead of prompting. Setting the knob
changes how sub-agent tool calls resolve:

- `"read_only"` (default) — live deny/ask rules apply; allow rules are
  ignored, so mutating tools fail closed (granted-dir fall-through Asks
  excepted) and read-only tools work.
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
  `always_ask` rules still apply (ask is checked before bypass, and an
  ask on a headless bridge fails closed). The bridge shares the daemon's
  live rule context (a mode override on a derived child), so mid-session
  deny/ask changes propagate immediately, and it never flips the
  interactive session's own mode. The out-of-cwd write boundary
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
failing closed on a fall-through Ask, and `read_only` never enables
`auto_grant_worktree_root`, so its bridge is never scoped. The fall-through
write allowance is keyed on the built-in `Tool`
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
win; only an explicit `always_ask`-rule Ask fails closed headless — a
fall-through Ask is allowed by bypass). Under the default `read_only`
policy the kit carries a live-context read-only bridge (deny/ask rules
apply, allow rules ignored), so mutating tools still fail closed —
except a fall-through Ask whose out-of-cwd target is already in a
granted search/write directory, which proceeds directly.

## Runtime modification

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

Persisted changes re-clone the live `ToolPermissionContext` under a dedicated
persist mutex immediately before writing `config.json`, so a concurrently
queued persister cannot overwrite newer grants with a stale clone. The
`PermissionManager` lock is released before config I/O; the config file RMW
itself stays serialized under `CONFIG_MUTEX`.

## Backward compatibility

- When the `permissions` field is absent from `config.json`, defaults are used (mode=Default, empty rules)
- `KervanConfig` preserves unknown fields via `#[serde(flatten)] extra`, ensuring forward compatibility

Previous: [Configuration: Search & Write Directories](configuration-search-writes.md) | [Index](./README.md) | Next: [Cross-Node Consent Gate](consent-gate.md)

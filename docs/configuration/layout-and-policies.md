# Configuration Reference

[Home](../../README.md) > [configuration](./README.md) > **Configuration Reference**

> Extracted from the root README — see [README.md](../../README.md) for the project overview.

## Directory Structure

```
~/.kervan/                          # User-level (global, cross-project) — $KERVAN_HOME replaces this root entirely (#371)
├── config.json                      # Main configuration
├── memory.jsonl                     # Global long-term memory
├── AGENTS.md                       # User-level instructions (loaded into the system prompt before the project files)
├── cron.json                        # Scheduled tasks
├── sessions/                        # Session transcripts (per-project)
│   └── {cwd_hash}-{uuid}.jsonl
├── skills/                          # Personal skills (cross-project) — never gated
│   └── my-skill.md
├── plugins/                         # User-level plugins
│   └── my-plugin/
│       ├── skills/
│       └── mcp.json
├── mcp.json                         # User-level MCP servers (executed by the daemon: stdio, http, sse)
├── models/                          # Local model files (whisper etc.)
│   └── ggml-base.bin
├── telemetry.db                    # Local telemetry (SQLite; turns + sessions + tool_health + shell_usage counters)
├── cross_session.db                # Cross-session search index (SQLite FTS5; backfilled from session snapshots at startup)
├── evolution/                       # Self-evolution data
│   ├── trajectories.jsonl           # Interaction history for RLHF
│   ├── candidates/                  # Auto-extracted skill candidates
│   └── training_export.jsonl        # Exported training data
├── telegram-gateway.pid             # Telegram gateway PID file
└── telegram-gateway.log             # Telegram gateway log

~/.agents/skills/                    # User-level cross-client skills (agentskills.io convention) — scanned after the brand-home and legacy ~/.kervan/skills roots, never gated

<project>/.kervan/                  # Project-level
├── config.json                      # Project-local config overrides (allowlist only: model, profile, turns, budgets)
├── KERVAN.md                       # Project instructions → system prompt
├── mcp.json                         # Project MCP servers
├── mcp.local.json                   # Local MCP overrides (gitignored)
├── memory.jsonl                     # Project-level memories
├── skills/                          # Project-specific skills — trust-gated (see trust_gate)
├── plugins/                         # Project-level plugins
├── backups/                         # File backups before edits
└── todo.json                        # Project todo list

<project>/.agents/skills/            # Project cross-client skills (agentskills.io convention) — trust-gated like .kervan/skills
```

**Skill scan precedence (#322, brand home per #371):** `<project>/.kervan/skills` → `<project>/.agents/skills` → **brand home** `$KERVAN_HOME/skills` (or `~/.kervan/skills` when `KERVAN_HOME` is unset) → legacy `~/.kervan/skills` → `~/.agents/skills` → plugin `skills/` dirs (`$KERVAN_HOME/plugins/*/skills`, then `~/.kervan/plugins/*/skills`, then `<project>/.kervan/plugins/*/skills`). Project scope overrides user scope (the universal agentskills.io collision convention); within a scope the client-native `.kervan` root wins over the cross-client `.agents` root, and within user scope the brand home wins over the legacy root. Same-name collisions resolve first-wins with a one-line shadow warning; plugin entries are never deduped. Cross-client `.agents` project skills are trust-gated exactly like `.kervan` project skills (see `trust_gate`).

**`KERVAN_HOME` and user-scope discovery (#371):** skill, plugin and MCP-config discovery resolve the user root through the daemon's state root — `KERVAN_HOME` when set (trimmed; blank = unset), else `~/.kervan`, else no user root at all (#669) — the same `brand::home_opt()` resolution cron, evolution and session state use. So a daemon started with `KERVAN_HOME=/srv/kervan` reads personal skills from `/srv/kervan/skills`, user plugins from `/srv/kervan/plugins/`, and user MCP servers from `/srv/kervan/mcp.json`.

The pre-#371 `$HOME`-derived roots stay as a **legacy fallback**, scanned _after_ the brand home:

- `~/.kervan/skills`, `~/.kervan/plugins/`, `~/.kervan/mcp.json` — still discovered, so an existing home keeps working after an upgrade. When the legacy root differs from the brand home and actually contains skills, discovery prints ONE `kervan skills:` line naming the legacy root and the brand-home path to move to; `kervan-core skills status` shows both roots in the precedence chain.
- `~/.agents/skills` — unaffected: the cross-client convention has no brand-home equivalent.

When `KERVAN_HOME` is unset and a user home resolves, the brand home _is_ `~/.kervan`, so the two roots are the same directory and are scanned exactly once (deduped by canonical path); with neither set there is no user root at all (#669): no duplicate catalog entries, no spurious shadow warning, and byte-identical behaviour to before #371.

## Skill Script Execution Policy

Directory-format skills may ship executable scripts next to `SKILL.md`. Inside a `read-only` trusted workspace the trust scope denies mutating tools — `Shell` (aliases `Bash`/`sh`/`pwsh`) included — so those scripts are unreachable by default. `trust_gate.allow_skill_scripts` is the operator's opt-in escape hatch for exactly that one denial (issue #334, policy B):

```json
{
  "trust_gate": {
    "enabled": true,
    "allow_skill_scripts": true
  }
}
```

- **Default `false`.** Unset means the read-only toolbelt denial stands unchanged.
- **Global config only.** Like the rest of `trust_gate`, this key is **not** in `PROJECT_OVERRIDABLE_KEYS`: a repo-local `<cwd>/.kervan/config.json` can never enable it (pinned by the `trust_gate_keys_are_not_project_overridable` test in `kervan-core/src/config.rs`).
- **Activated skills only.** The allowance considers only directories of skills the model has actually activated in this session, recorded in a shared `SkillScriptDirs` cell that mirrors the #329 trust-skill snapshot cell — team and sub-agent kits inherit it through the normal headless-kit clone.
- **Absolute paths only.** The `<skill_content>` wrapper prints a `Skill directory: <absolute path>` line, and that line is the contract. Every path-shaped token in the command must be absolute and must canonicalize (symlinks resolved) to a location under an activated skill directory. A nonexistent path denies (it can never be proven to be inside); a symlink escape denies.
- **No composition & strict invocation shape.** A command containing `;`, `|`, `&`, `&&`, `||`, `$`, `$(`, a backtick, `>`, `<`, `{`, `}`, `(`, `)`, `\`, or a newline (`\n`/`\r`) is ineligible, as is any inline-eval flag (`-c`, `-e`, `-E`, `-m` — including clustered short flags like `-xc` or `-lc` — `--command`, or `--eval`). Token 0 must be either a direct absolute executable inside an activated skill directory or an allowlisted interpreter (`sh`, `bash`, `dash`, `zsh`, `python`, `python3`, `node`, `bun`, `deno`, `ruby`, `perl`) with the script's absolute path as token 1: a command that can compose a second command, pipe a payload into an interpreter, or expand into different bytes than the ones inspected cannot be constrained by a path prefix.
- **Flat-file skills grant nothing.** Only directory-format skills have a directory to scope an allowance to.
- **Defense in depth.** The allowance skips **only** the trust-scope read-only denial. Normal permission resolution still runs, so interactive sessions may still be prompted and headless bridge sessions still fail closed.
- **Full session privileges.** The allowance is not a sandbox: an allowed script runs as the session user with the session's full privileges (filesystem, network, environment) — it is only exempt from the read-only trust denial.
- **Audited.** Every permitted invocation emits a `skill.script_allowed` event on the fleet event feed, carrying the invoked-into skill directory and the command truncated to 200 characters.

Previous: [Command Reference](../features/command-reference.md) | [Index](./README.md) | Next: [Main Configuration](main-config.md)

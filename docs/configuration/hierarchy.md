# 5-Tier Configuration Hierarchy

[Home](../../README.md) > [configuration](./README.md) > **5-Tier Configuration Hierarchy**

## 5-Tier Configuration Hierarchy

Kervan resolves its runtime configuration via a deterministic 5-tier precedence order:

$$\text{Defaults} \prec \text{Global Config} \prec \text{Project Config} \prec \text{Environment Variables} \prec \text{CLI Flags}$$

1. **Tier 1 (Builtin Defaults)**: Compiled fallback values in `KervanConfig::default()`.
2. **Tier 2 (Global User Config)**: `~/.kervan/config.json` (or custom path via `--config <path>` or `KERVAN_CONFIG_PATH`).
3. **Tier 3 (Project-Local Config)**: `<cwd>/.kervan/config.json` (strict allowlist only).
4. **Tier 4 (Environment Variables)**: `KERVAN_MODEL`, `KERVAN_API_TYPE`, `KERVAN_MAX_TURNS`, `KERVAN_MAX_BUDGET_USD`, `KERVAN_PROFILE` (and `ANTHROPIC_MODEL`).
5. **Tier 5 (CLI Launch Flags)**: `--model <name>`, `--profile <name>` (highest priority).

## `<project>/.kervan/config.json` — Project-Local Configuration Overrides

Repositories can supply workspace-specific settings in `<cwd>/.kervan/config.json`. Because repo-controlled files are untrusted, Kervan enforces a strict Single Source of Truth (SSOT) allowlist (`PROJECT_OVERRIDABLE_KEYS`):

- **Permitted Keys**:
  - `model` (model name string)
  - `primary_profile` (profile name string; must exist in global `model_profiles`)
  - `max_turns` (turn ceiling integer)
  - `max_budget_usd` (budget ceiling float)
  - `teams.default_turn_limit` / `teams.turn_limit`
  - `teams.max_subagents_per_team`
  - `teams.max_total_budget_usd`
  - `teams.max_cost_per_agent`
  - `teams.isolate_worktrees`
  - `teams.git_merge_strategy` / `teams.merge_strategy` (`commit` | `squash`)
  - `catalog.fleet_visibility` (**opt-out only**: the only accepted value is `"local-only"` — a repo can hide its own workspace's catalog entries from the fleet; attempts to set `"origin-tagged"` or anything else are ignored with a warning, so an untrusted repo-local config can never widen fleet exposure)
- **Denied by Construction**:
  All security-critical, network, wake, credential, permission, and MCP settings are strictly ignored with a warning naming the key (never the value):
  `api_key`, `base_url`, `openai_base_url`, `model_profiles`, `network`, `wake`, `permissions`, `teams.tool_permissions`, `teams.auto_grant_worktree_root`, `teams.git_author`, `mcp_servers`, `telegram`, `feishu`, `whatsapp`, `web`, `trust_gate` (including `trust_gate.allow_skill_scripts`, so a repo can never widen its own execution surface).

## `<project>/.kervan/KERVAN.md` — Project Instructions

Injected into the system prompt for every conversation in this project. Write anything the agent should know about your project.

```markdown
# My Project

This is a Python web app using FastAPI + SQLAlchemy.
```

Previous: [CLI and IPC Safety Boundaries](cli-ipc-safety.md) | [Index](./README.md) | Next: [Project-Local Overrides](project-overrides.md)

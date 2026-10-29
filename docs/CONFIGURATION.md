# Configuration Reference

> Extracted from the root README — see [README.md](../README.md) for the project overview.

### Directory Structure

```
~/.kervan/                          # User-level (global, cross-project)
├── config.json                      # Main configuration
├── memory.jsonl                     # Global long-term memory
├── USER.md                         # Persistent user profile (injected into the system prompt)
├── cron.json                        # Scheduled tasks
├── sessions/                        # Session transcripts (per-project)
│   └── {cwd_hash}-{uuid}.jsonl
├── skills/                          # Personal skills (cross-project)
│   └── my-skill.md
├── plugins/                         # User-level plugins
│   └── my-plugin/
│       ├── skills/
│       └── mcp.json
├── mcp.json                         # User-level MCP servers (executed by the daemon: stdio, http, sse)
├── models/                          # Local model files (whisper etc.)
│   └── ggml-base.bin
├── telemetry.db                    # Local telemetry (SQLite; turns + sessions)
├── cross_session.db                # Cross-session search index (SQLite FTS5; backfilled from session snapshots at startup)
├── evolution/                       # Self-evolution data
│   ├── trajectories.jsonl           # Interaction history for RLHF
│   ├── candidates/                  # Auto-extracted skill candidates
│   └── training_export.jsonl        # Exported training data
├── telegram-gateway.pid             # Telegram gateway PID file
└── telegram-gateway.log             # Telegram gateway log

<project>/.kervan/                  # Project-level
├── config.json                      # Project-local config overrides (allowlist only: model, profile, turns, budgets)
├── KERVAN.md                       # Project instructions → system prompt
├── mcp.json                         # Project MCP servers
├── mcp.local.json                   # Local MCP overrides (gitignored)
├── memory.jsonl                     # Project-level memories
├── skills/                          # Project-specific skills
├── plugins/                         # Project-level plugins
├── backups/                         # File backups before edits
└── todo.json                        # Project todo list
```

### `~/.kervan/config.json` — Main Configuration

The recommended format uses **named model profiles** — each profile carries its
own API key, base URL, and context window:

```json
{
  "model_profiles": {
    "glm52": {
      "model": "glm-5.2",
      "api_type": "anthropic",
      "api_key": "sk-...",
      "base_url": "https://open.bigmodel.cn/api/anthropic",
      "context_window": 1000000
    },
    "haiku": {
      "model": "claude-3-5-haiku-20241022",
      "api_type": "anthropic",
      "api_key": "sk-ant-..."
    }
  },
  "primary_profile": "glm52",
  "fallback_profiles": ["haiku"],
  "telegram": {
    "token": "<telegram-bot-token>",
    "allowedChatIds": [12345678]
  },
  "feishu": {
    "allowedChatIds": ["oc_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"]
  },
  "permissions": {}
}
```

| Field                                                                     | Type            | Default  | Description                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| ------------------------------------------------------------------------- | --------------- | -------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `model_profiles.<name>`                                                   | object          | `{}`     | Named profile: `model`, `api_type`, `api_key?`, `base_url?`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `model_profiles.<name>.context_window`                                    | number          | `200000` | Context window in tokens                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `model_profiles.<name>.auto_compact_threshold_ratio`                      | number          | `0.7`    | Auto-compact at this fraction of the window                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `model_profiles.<name>.max_retries_per_model`                             | number          | `2`      | Retries before falling back                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `model_profiles.<name>.unit_price`                                        | object          | `null`   | Optional per-million-token USD prices (`input`, `output`) for cost accounting                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `primary_profile`                                                         | string          | —        | Profile used by default                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `fallback_profiles`                                                       | string[]        | `[]`     | Profiles to try when the primary fails                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `context_window`                                                          | number          | `200000` | Top-level default (flat format)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `auto_compact_threshold_ratio`                                            | number          | `0.7`    | Top-level default (flat format)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `tool_output_threshold_chars`                                             | number          | `200000` | Global cap on a single tool output (chars). The executor applies the smaller of this and the tool's own limit; oversized output is persisted to disk                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `max_turns`                                                               | number          | `null`   | Hard cap on agent turns per query (null = unbounded; the loop stops when the model stops calling tools). Headless engines keep their own tighter limits                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `max_budget_usd`                                                          | number          | `null`   | Per-query cost ceiling in USD. One grace call is allowed at the limit, then the query stops with a `budget_exceeded` error. Cron jobs always cap at 1.0 (30 turns)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `max_tokens`                                                              | number          | `16384`  | Output token cap sent with every model request                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `bash_max_timeout_ms`                                                     | number          | `600000` | Hard ceiling for a single Bash call; a tool-call `timeout` above it is clamped down. Sized for release builds and full test suites                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `max_parallel_tools`                                                      | number          | `8`      | Cap on how many concurrency-safe tools run in parallel per turn; excess requests queue                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `micro_compact_min_age_secs`                                              | number          | `86400`  | Minimum age (seconds) of a tool result before micro-compact may replace it with a placeholder. Lower (e.g. `3600`) for aggressive clearing                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `micro_compact_min_chars`                                                 | number          | `8192`   | Minimum serialized size (chars) of a tool result before micro-compact may clear it. Only results BOTH older than the age threshold AND larger than this are cleared                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `telemetry_enabled`                                                       | boolean         | `true`   | Master switch for telemetry recording; `false` drops events instead of writing to `telemetry.db`. Toggle at runtime with `/telemetry on\|off`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `mcp_enabled`                                                             | boolean         | `true`   | MCP client master switch; `false` skips MCP discovery entirely and no MCP tools are registered                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `mcp_startup_timeout_secs`                                                | number          | `10`     | Seconds budgeted to EACH MCP handshake step (initialize, tools/list page); a hung server cannot stall daemon boot beyond a bounded multiple of this                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `mcp_call_timeout_secs`                                                   | number          | `300`    | Seconds budgeted to a single MCP tool call                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `mcp_max_restarts`                                                        | number          | `10`     | Reconnect attempts for a down MCP server (exponential backoff 1s→60s) before the slot parks; `/mcp refresh` revives it with a fresh budget                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `mcp_deferred_tools`                                                      | boolean         | `true`   | Register MCP tools as deferred stubs (placeholder schema) that expand to the full schema for the rest of a query once the model calls the tool or finds it via tool search                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `permissions`                                                             | object          | —        | Tool permission rules and knobs (`always_allow_rules`, `always_deny_rules`, `always_ask_rules`, `additional_search_dirs`, `additional_write_dirs`) — see [PERMISSIONS.md](PERMISSIONS.md)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `teams.*`                                                                 | object          | —        | Team orchestration: `enabled`, `max_subagents_per_team` (`8`), `max_total_budget_usd` (`10.0`, live team-spend cap enforced at pre-spawn and turn boundaries; teams without an explicit budget inherit it), `default_turn_limit` (`50`), `max_tokens_per_agent` (unset = no token cap), `max_cost_per_agent` (`1.0`), `agent_timeout_secs` (`900`), `max_team_duration_secs` (`1800`), `step_by_step_default` (`false`, default reasoning cadence for team agents), `tool_permissions`, `lean_subagent_context` (`true`, names-only skills + no team guidance for sub-agents), `telemetry_emit` (`true`, gates the one `team-rollup` `task.completed` telemetry line per team close; the per-agent feed events stay on) — see [TEAMS.md](TEAMS.md)                |
| `trust_gate.*`                                                            | object          | —        | Workspace trust registry and gate — **global-config-only** (not in `PROJECT_OVERRIDABLE_KEYS`, so a repo-local config can never grant trust to itself): `enabled` (`false` = **shadow mode**: untrusted workspaces only leave a `workspace.untrusted` audit record on the fleet event feed and nothing blocks) and `trusted_workspaces` (entries keyed by the SHA-256 of the canonical git-toplevel path, each carrying `scope` (`"full"` \| `"read-only"`), `via`, optional `git_remote` (userinfo stripped) and `trust_model_version`). Manage with `kervan trust add\|list\|revoke` or `KERVAN_TRUST_WORKSPACE=1` (one-shot, never persisted); a running daemon picks up registry changes on `config reload` or restart — see [INTERNALS.md](INTERNALS.md) §14 |
| `fixtures.*`                                                              | object          | —        | Fixture loop (24D): `enabled` (`false` — the tick loop ships inert until switched on) and `dir` (default `<kervan_home>/_fixture/`; every `*.json` there declares one fixture). Global config only — `fixtures.*` is deliberately NOT project-overridable. See INTERNALS.md "Fixture loop (24D)" for the spec format and governance gates                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `catalog.*`                                                               | object          | —        | Central catalog knobs: `reactive` (`true`), `debounce_ms` (`300`), `max_lag` (`10000`), `conflict_policy`, `search` (`enabled`: false, `provider`: null, `max_doc_bytes`: 65536), and `fleet_visibility` (`"origin-tagged"`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `wake.*`                                                                  | object          | —        | Event-driven wake-ups: `enabled` (`true`), `max_turns` (`30`), `max_cost_usd` (`1.0`), `max_concurrent` (`2`), `default_min_interval_secs` (`60`), `max_payload_chars` (`4000`), `history_limit` (`50`), `webhook_bind` (unset = no listener) — see [EVENT-WAKEUPS.md](EVENT-WAKEUPS.md)                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `network.*`                                                               | object          | —        | Daemon network settings: `proxy` (optional HTTP/S proxy URL), `http1_only` (`false`), `api_timeout_secs` (`300` - hard wall-clock timeout for LLM API calls)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `search.*`                                                                | object          | —        | Web search configuration: `brave_api_key` (resolved before `BRAVE_SEARCH_API_KEY`), `timeout_secs` (`30`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `image.*`                                                                 | object          | —        | Image generation and editing: `api_key`, `base_url`, `model` (`cogview-4-250304`), `timeout_secs` (`60`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `gateways.*`                                                              | object          | —        | Gateway configurations (`telegram`, `feishu`, `whatsapp`, `web`), synchronized with top-level gateway keys                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `telegram.token`                                                          | string          | —        | Telegram bot token from @BotFather                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `telegram.allowedChatIds`                                                 | number[]        | `[]`     | Allowed chat IDs (required; empty = reject all and refuse startup)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `telegram.proxy`                                                          | string          | `null`   | Egress proxy URL for ALL Telegram traffic (Bot API + file downloads). Schemes: `http://`, `https://`, `socks5://`, `socks5h://` (credentials may be embedded in the URL). Resolution order: this knob → `HTTPS_PROXY`/`https_proxy` env (unless `NO_PROXY` exempts `api.telegram.org`) → direct. Unset default behavior is unchanged; a malformed URL fails gateway startup with an actionable error.                                                                                                                                                                                                                                                                                                                                                             |
| `telegram.escalationChatId`                                               | number          | `null`   | Operator chat for mailbox-escalation pushes (the gateway tails the fleet event feed for `mailbox.escalation` envelope-loss rows). `null` = the first `allowedChatIds` entry. Escalations emitted while the gateway is down are not pushed; the feed remains the record.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `feishu.allowedChatIds`                                                   | string[]        | `[]`     | Allowed Feishu chat IDs (required; empty = reject all and refuse startup)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `whatsapp.enabled`                                                        | boolean         | `false`  | Start the WhatsApp gateway                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `whatsapp.phoneNumber`                                                    | string          | —        | Bot's own phone number (E.164)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `whatsapp.allowFrom`                                                      | string[]        | `[]`     | Allowed sender numbers, E.164 (empty = reject all)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `whatsapp.dmPolicy` / `whatsapp.groupPolicy`                              | string          | —        | `allow` / `ignore` per conversation type (defaults: dm `allow`, group `ignore`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `whatsapp.maxQueueSize`                                                   | number          | —        | Per-chat message queue bound                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `whatsapp.mediaEnabled` / `whatsapp.mediaMaxSizeMb`                       | bool / number   | —        | Inbound media handling                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `whatsapp.reconnectMaxMs` / `whatsapp.proxy` / `whatsapp.sharedSessionId` | —               | —        | Reconnect backoff cap, proxy URL, daemon session tag                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `web.token`                                                               | string          | random   | Web UI auth token (`KERVAN_WEB_TOKEN` env overrides)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `web.host` / `web.port`                                                   | string / number | `null`   | Web gateway bind host (default `127.0.0.1`; `KERVAN_WEB_HOST` env and the `--host` flag override) and port (default `8080`; the `--port` flag overrides)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `mesh.*`                                                                  | object          | —        | Fleet Mesh (experimental, off by default): `enabled` (`false`), `bind_addr` (`"0.0.0.0"`), `listen_port` (`4242`), `node_alias` (default: hostname), `discovery_enabled` (`true`) with `discovery_mode` (`"active"` \| `"passive"` \| `"disabled"`) and `multicast_enabled`/`multicast_addr` (UDP beacon fallback, `239.255.42.99:53535`), `max_peers` (`32`), `heartbeat_interval_secs` (`15`), `connection_timeout_secs` (`60`), `capabilities` (beacon strings, e.g. `["linux-x86_64", "cuda-12"]`), `remote_worktree_base` (sandbox root for inbound remote sub-agent tasks — unset refuses inbound remote execution), `state_dir` (default `~/.kervan/`) — see [INTERNALS.md](INTERNALS.md)                                                                  |
| `memory.*`                                                                | object          | —        | Long-term memory decay: `decay_rate`, `recall_boost`, `confirm_boost`, `reject_penalty`, `archive_threshold`, `max_entries`, `cleanup_interval_hours`, `prompt_char_budget` (chars allowed in the always-on memory prompt fragment, default 6000); `decision_extraction.enabled` (auto-extract decisions from architectural deliverables, default true) and `decision_extraction.min_importance` (importance assigned to persisted decisions, default 0.85, clamped to 0.0–1.0)                                                                                                                                                                                                                                                                                   |

The legacy **flat format** still works and is auto-migrated to a `"primary"`
profile (plus `fallback_N` profiles) on load:

```json
{
  "model": "claude-sonnet-4-20250514",
  "fallback_models": ["claude-3-5-haiku-20241022"],
  "max_retries_per_model": 2,
  "api_type": "anthropic",
  "openai_base_url": null
}
```

Per-profile `api_key` is only expressible in the profiles format. The
per-profile `max_retries_per_model` is synced into the top-level field the
fallback chain reads; the top-level `tool_output_threshold_chars` caps every
tool result unless a tool declares a tighter limit.

`~/.kervan/warmup.json` (auto-created) stores context-warmup tuning.

WhatsApp session credentials are stored under `~/.kervan/whatsapp-auth/`
(the directory restricted to the owner `0700`, credential files `0600`).

### `mcp.json` — MCP servers

MCP servers are configured in `~/.kervan/mcp.json` (user scope),
`<cwd>/.kervan/mcp.json` (project), `<cwd>/.kervan/mcp.local.json`
(gitignored overrides), and `plugins/*/mcp.json` in either scope. The first
definition of a name wins. At boot the daemon connects every enabled server —
spawning `stdio` processes and reaching `http` (Streamable HTTP) / `sse`
(legacy HTTP+SSE) endpoints — and registers their tools as
`mcp__<server>__<tool>` in a live catalog: `notifications/tools/list_changed`
and `/mcp refresh [server]` re-fetch catalogs and republish without a
restart.

```json
{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "some-fs-server", "/home/me/projects"],
      "env": { "SOME_TOKEN": "..." }
    },
    "remote": {
      "type": "http",
      "url": "https://mcp.example.com/mcp",
      "headers": { "Authorization": "Bearer ..." }
    },
    "legacy": { "url": "http://localhost:8080/sse", "disabled": true }
  }
}
```

| Field      | Type     | Default                              | Description                                                                                                                            |
| ---------- | -------- | ------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------- |
| `command`  | string   | —                                    | Executable to spawn (required for stdio servers)                                                                                       |
| `args`     | string[] | `[]`                                 | Command-line arguments                                                                                                                 |
| `env`      | object   | `{}`                                 | Extra environment for the server process. Values are secrets: never logged, never sent to clients                                      |
| `headers`  | object   | `{}`                                 | HTTP headers for url-based transports (e.g. Authorization). Secret-handled like `env`; reserved transport headers cannot be overridden |
| `type`     | string   | `stdio` (or `sse` when `url` is set) | Transport: `stdio`, `http` (Streamable HTTP), or `sse` (legacy HTTP+SSE)                                                               |
| `disabled` | boolean  | `false`                              | Skip the server entirely                                                                                                               |

Every MCP tool call goes through the standard permission pipeline (default
Ask; whole-tool allow rules work by the `mcp__<server>__<tool>` name). Tools
register as deferred stubs by default (`mcp_deferred_tools`) and expand to
their full schema for the rest of a query once used or surfaced by tool
search. See also the `mcp_*` knobs in the main table above.
Environment variables:

- `KERVAN_MODEL` — overrides the active model name (fallback: `ANTHROPIC_MODEL`)
- `KERVAN_API_TYPE` — overrides the primary API protocol (`anthropic`, `openai`, `gemini`)
- `KERVAN_MAX_TURNS` — hard ceiling on turns per query
- `KERVAN_MAX_BUDGET_USD` — per-query cost ceiling in USD
- `KERVAN_PROFILE` — selects primary model profile by name (must exist in `model_profiles`)
- `ANTHROPIC_API_KEY` — API key, used when the active profile has no `api_key`
- `ANTHROPIC_MODEL` — overrides the active model name (fallback if `KERVAN_MODEL` unset)
- `ANTHROPIC_BASE_URL` — used as the base URL when `base_url` / `openai_base_url` is not set in config
- `ANTHROPIC_API_PATH` — overrides the Anthropic messages path
- `OPENAI_API_KEY` / `OPENAI_BASE_URL` — credentials for `api_type: "openai"` profiles without a profile key
- `BRAVE_SEARCH_API_KEY` — for WebSearch tool
- `IMAGE_GEN_MODEL` — image generation model override
- `KERVAN_SANDBOX_IMAGE` — Docker image for `--sandbox docker`
- `KERVAN_HTTP1_ONLY` — force HTTP/1.1 for the Anthropic endpoint
- `KERVAN_LOG_FORMAT` — set to `json` to emit structured JSON log lines from the TS surfaces (CLI/TUI/gateways) instead of the default text format
- `WHISPER_CLI` — binary path for voice input transcription (default `whisper-cli`); `WHISPER_MODEL` overrides the model path (see `/voice`)
- `KERVAN_FEISHU_BOT_OPEN_ID` — Feishu gateway: bot identity used to ignore message echoes (per-deployment override)
- `TELEGRAM_BOT_TOKEN` — fallback for `telegram.token`
- `KERVAN_TELEGRAM_CWD` — Telegram gateway: project directory override
- `KERVAN_TG_THINKING` — Telegram gateway: Thought (💭) preview policy; `off` = never send, `all` = one preview per thinking→assistant transition (legacy), unset or any other value = capped at one preview per turn (default)
- `KERVAN_WEB_TOKEN` / `KERVAN_WEB_HOST` — Web gateway auth token and bind host (port comes from `web.port` in config or the `--port` flag)
- `KERVAN_WAKE_WEBHOOK_TOKEN` — wake webhook listener bearer token (env only, never in config files); unset or empty = every request rejected
- `KERVAN_CONFIG_PATH` — explicit config file path override (takes highest precedence across core, CLI/TUI, and gateways); the value is trimmed, blank = unset
- `KERVAN_HOME` — directory containing `config.json` (`~/.kervan` override across core, CLI/TUI, and gateways); the value is trimmed everywhere (the shared `kervanHome()` TS helper and the Rust `config_path`), blank = unset, so a whitespace-padded value cannot fork a second root
- `KERVAN_CAS_FORCE_REHASH` — set to exactly `1` to bypass the CAS publish-side hash memo (see "CAS deliverables & catalog registration" below): every publish re-hashes from the bytes instead of reusing memoized digests. Default unset (memo hits allowed). A distrust/forensics escape hatch — recomputed digests still refresh the memo, so unsetting the knob resumes normal hits
- `XDG_RUNTIME_DIR` — daemon socket location on Linux

### 5-Tier Configuration Hierarchy

Kervan resolves its runtime configuration via a deterministic 5-tier precedence order:

$$\text{Defaults} \prec \text{Global Config} \prec \text{Project Config} \prec \text{Environment Variables} \prec \text{CLI Flags}$$

1. **Tier 1 (Builtin Defaults)**: Compiled fallback values in `KervanConfig::default()`.
2. **Tier 2 (Global User Config)**: `~/.kervan/config.json` (or custom path via `--config <path>` or `KERVAN_CONFIG_PATH`).
3. **Tier 3 (Project-Local Config)**: `<cwd>/.kervan/config.json` (strict allowlist only).
4. **Tier 4 (Environment Variables)**: `KERVAN_MODEL`, `KERVAN_API_TYPE`, `KERVAN_MAX_TURNS`, `KERVAN_MAX_BUDGET_USD`, `KERVAN_PROFILE` (and `ANTHROPIC_MODEL`).
5. **Tier 5 (CLI Launch Flags)**: `--model <name>`, `--profile <name>` (highest priority).

### `<project>/.kervan/config.json` — Project-Local Configuration Overrides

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
  `api_key`, `base_url`, `openai_base_url`, `model_profiles`, `network`, `wake`, `permissions`, `teams.tool_permissions`, `teams.git_author`, `mcp_servers`, `telegram`, `feishu`, `whatsapp`, `web`.

### `<project>/.kervan/KERVAN.md` — Project Instructions

Injected into the system prompt for every conversation in this project. Write anything the agent should know about your project.

```markdown
# My Project

This is a Python web app using FastAPI + SQLAlchemy.
```

### Fleet Visibility (`catalog.fleet_visibility`)

Controls whether this workspace's catalog entries participate in fleet-wide discovery (#208 W7). Two values:

- `"origin-tagged"` (**default**): entries are visible to paired/authorized mesh peers with origin + attestation attribution (the ADR #180 Phase-1 behavior). Sensitive artifacts stamped `min_viewer_tier` (a mesh trust-tier name, e.g. `"director"`) surface only for tier-authorized viewers — the same `TrustTier` model the agent mailbox gate enforces. Stamps fail closed: malformed or non-string stamp values hide the entry, and the quarantined `Untrusted` tier sees nothing, stamp or not.
- `"local-only"`: this workspace NEVER leaks catalog entries into fleet queries/aggregates (`aggregate_fleet_status`, `query_all` fan-out, omni-search federation including the cross-project deliverable scan that serves remote peers) and publishes nothing onto the fleet event bus, so nothing propagates over the mesh bridge. Entries remain node-local.

Setting it globally (either value) in `~/.kervan/config.json` (governs the daemon's active workspace):

```json
{ "catalog": { "fleet_visibility": "local-only" } }
```

Per-workspace override in `<project>/.kervan/config.json` accepts **only** `"local-only"` (hide yourself; you can never use a repo-local file to widen exposure). The override applies both to the daemon's active workspace and to every other registered workspace when its store is opened for a fleet query — a repo can always hide its own entries, wherever they are served from. An absent knob means `"origin-tagged"` — zero behavior change for existing workspaces.

Fleet queries report the sha-deduped logical-artifact total (`total_logical_artifacts` in `catalogFleetStatus` / `kervan-team catalog fleet`): the same artifact registered by its publisher and its landing node counts once. Registration events feed a bounded in-memory fleet fold (stalest entries evicted past 4096 artifacts).

Sensitive stamps get a real producer through the mailbox doctrine: accepting a `context_handoff` or `decision_request` envelope that references a locally-held artifact stamps that artifact with the message class's own delivery tier (`director`) in the local catalog, so what rode a director-class exchange stays director-visible in fleet queries. The stamp is monotone — a director-class exchange never loosens an existing higher (or kill-switch malformed) stamp.

### CAS Deliverables & Catalog Registration

Remote sub-agent deliverables travel as **content-addressed CAS transfers**, not a shared filesystem (issues #180/#210, `mesh::cas_publish` + the CAS return leg):

- **Manifest-declared only**: publication covers exactly the paths declared in the `deliverables` list (threaded from the team spec's / team object's `agents[].deliverables`, the inline `TeamTool` agents list (#222), or the `subagent_task` request input). An empty or missing list means no publication — nothing is scraped from the execution directory. Every path is re-validated against worktree containment (absolute paths and `..` rejected), size-capped (`CAS_MAX_TRANSFER_BYTES`, 256 MiB), and capped at 16 files per dispatch.
- **Sha verified before landing**: each published file is hashed with a streaming SHA-256, and both transfer directions re-verify the digest — the worker before promoting bytes into its store, the caller before landing fetched bytes into the workspace. Catalog registration on both sides (publisher + landing perspectives) is sha-anchored with the VERIFIED digest; cache/CAS blobs are never registered.
- **The hash memo is local trusted state**: resumable re-publish keeps a per-store memo at `<store>/memo.json` mapping (project slug, canonical path, size, mtime) → sha256, so unchanged deliverables skip the re-hash/re-write and all-hit publishes log `resumable: N/N cache-hit`; a fetch whose sha is already in the caller's local store short-circuits before any network dial. This is the ccache-class tradeoff: content changed at the exact same size AND mtime yields a stale sha. Entries are written only from locally computed hashes — never from peer/network input. When that tradeoff is unacceptable (distrust, forensics), set `KERVAN_CAS_FORCE_REHASH=1` (see environment variables above) to force full re-hashing while still refreshing the memo.

### Dynamic Configuration Hot-Reload & Runtime Mutation

Kervan allows updating models, operational knobs, tool caps, and permissions without restarting the daemon or disconnecting gateways.

#### Interactive Commands (CLI / TUI)

- `/config` (or `/config show`): Print full configuration with secret credentials (`api_key`, `token`, `password`) masked.
- `/config reload`: Hot-reload `~/.kervan/config.json` from disk. Applies changes to all models, timeouts, concurrency limits, and in-memory caches immediately.
- `/config set <key> <value> [--confirm]`: Atomically modify a configuration key and write it to `~/.kervan/config.json`. Dotted paths (`catalog.debounce_ms`, `network.api_timeout_secs`) are supported.

#### JSON-RPC Methods

- `config.reload`: Re-reads configuration from disk, validates JSON syntax, syncs live atomics, and broadcasts a `config/reloaded` notification.
- `config.set`: Mutates a key/value pair. Privileged keys (`permissions.*`, `network.*`, `wake.webhook_bind`, `teams.tool_permissions`) require `"confirm": true`. Secret keys are forbidden via IPC.

#### Operational Knobs & Live Atomics

The following caps update immediately at runtime across all in-flight and future turns:

- `max_parallel_tools` (`config::max_parallel_tools()`)
- `bash_max_timeout_ms` (`config::bash_max_timeout_ms()`)
- `tool_output_threshold_chars` (`config::tool_output_threshold()`)

### TypeScript Unified Config SDK (`kervan-ipc/config`)

All TypeScript surfaces (`ts-ipc`, `tui`, `gateways/telegram`, `gateways/feishu`, `gateways/whatsapp`, `gateways/web`) share a single canonical configuration module exported from `kervan-ipc/config` (`ts-ipc/config.ts`).

- **Typed Models**: Full parity with Rust `KervanConfig` and gateway sub-sections (`KervanConfig`, `ModelProfile`, `TelegramConfig`, `FeishuConfig`, `WhatsAppConfig`, `WebConfig`, `WakeConfig`, etc.).
- **Operations**:
  - `configPath(customPath?)`: Standardized resolution (`customPath` > `KERVAN_CONFIG_PATH` > `KERVAN_HOME/config.json` > `~/.kervan/config.json`).
  - `loadConfig(customPath?)`: Safe deserialization, automatic profile normalization, and gateway configuration mapping.
  - `saveConfig(config, customPath?)`: Atomic `.tmp` file write with strict `0600` permissions on Unix.
  - `resolveApiKey(config, profileName?)`: Credential resolution matching Rust core precedence (profile key > legacy key > provider environment variables).
  - `maskSecretValues(config)`: Recursive masking for API keys, tokens, secrets, and passwords.

## See also

- [Multi-agent teams](TEAMS.md)
- [Usage guide](USAGE.md)
- [Permission system](PERMISSIONS.md)
- [Features & command reference](FEATURES.md)

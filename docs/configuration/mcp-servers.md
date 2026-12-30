# MCP Servers

[Home](../../README.md) > [configuration](./README.md) > **MCP Servers**

## `mcp.json` — MCP servers

MCP servers are configured in `~/.kervan/mcp.json` (user scope),
`<cwd>/.kervan/mcp.json` (project), `<cwd>/.kervan/mcp.local.json`
(gitignored overrides), and `plugins/*/mcp.json` in either scope. The first
definition of a name wins. At boot the daemon connects every enabled server —
spawning `stdio` processes and reaching `http` (Streamable HTTP) / `sse`
(legacy HTTP+SSE) endpoints — and registers their tools as
`mcp__<server>__<tool>` in a live catalog: `notifications/tools/list_changed`
and `/mcp refresh [server]` re-fetch catalogs and republish without a
restart. **`kervan config reload` — and `config.set` on any `mcp_*` key —
also reconciles the server set itself (#1333, #1375):** newly added servers start, edited ones (or a changed launch knob
such as `mcp_startup_timeout_secs` / `mcp_deferred_tools`) are rebuilt,
removed or disabled ones are stopped with their tool bucket withdrawn, and an
`mcp_enabled` flip applies live (`false` stops every server). A spec that
cannot be applied live (unsupported transport, missing command or http(s)
url) is kept visible as `skipped` in `listMcpServers` and named in the
reload or `config.set` response's `non_reloadable_ignored` on the call that
introduces or changes it — neither ever reports a silent clean success for a
newly invalid spec (a later reconcile with the spec unchanged reports it
`unchanged`).
No daemon restart is needed.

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
- `KERVAN_LOG_FORMAT` — set to `json` to emit structured JSON log lines from the TS surfaces (CLI/gateways) and the Rust core daemon instead of the default text format. The shipped systemd unit and launchd plist set it to `json`. In the Rust core, both formats prefix every line with an ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SS.ssssssZ`). Daemon lifecycle lines (client connect/disconnect, session close, shutdown, accept errors) go through `tracing` and carry `kind="lifecycle"` plus `session_id`, `client_id` and `cwd` where known; the human wording is unchanged, so existing greps keep working
- `RUST_LOG` — tracing filter directives for Rust core logs (for example `debug` or `kervan_core=trace,warn`); unset or blank defaults to `info`. Combine with `KERVAN_LOG_FORMAT=json` for structured output. CLI program output on stdout is unaffected. Broad directives such as `debug` also enable verbose dependency logs; prefer `kervan_core=debug` to limit output
- `WHISPER_CLI` — binary path for voice input transcription (default `whisper-cli`); `WHISPER_MODEL` overrides the model path (see `/voice`)
- `KERVAN_FEISHU_BOT_OPEN_ID` — Feishu gateway: bot identity used to ignore message echoes (per-deployment override)
- `CUDA_PATH` — mesh capability probe: if set (or `/dev/nvidia0` / `/usr/local/cuda` exists), the daemon advertises a `cuda` hardware capability to fleet peers during pairing
- `WATCHDOG_PID` / `WATCHDOG_USEC` — set by systemd itself when the unit configures `WatchdogSec=`; the daemon honours the sd_watchdog protocol when present (nothing for an operator to configure)
- `KERVAN_WAKE_WEBHOOK_TOKEN` — bearer token for the optional wake webhook listener (`wake.webhook_bind`); requests are rejected unless the header matches. Setup in [EVENT-WAKEUPS.md](../operations/README.md)
- `TELEGRAM_BOT_TOKEN` — fallback for `telegram.token`
- `KERVAN_TELEGRAM_CWD` — Telegram gateway: project directory override
- `KERVAN_TG_THINKING` — Telegram gateway: Thought (💭) preview policy; `off` = never send, `all` = one preview per thinking→assistant transition (legacy), unset or any other value = capped at one preview per turn (default)
- `KERVAN_WEB_TOKEN` / `KERVAN_WEB_HOST` — Web gateway auth token and bind host (port comes from `web.port` in config or the `--port` flag)
- `KERVAN_WEB_ALLOWED_ROOTS` — Web gateway: comma-separated absolute workspace roots the browser may select via `?cwd=` (symlink-resolved, segment-compared; non-absolute or missing entries dropped). Precedence: `--allowed-roots` > `KERVAN_WEB_ALLOWED_ROOTS` > `web.allowed_roots` in `config.json` > `KERVAN_WEB_DEFAULT_ROOTS` (`$HOME` / `%USERPROFILE%` in installed `kervan-web` launchers) > gateway cwd (`kervan-web/src/workspace_roots.rs`); the cwd rung is guarded (#1298) — a cwd inside the state root (or unresolvable) falls back to the operator home instead, logged as `source=home-substituted` on the `[web] Allowed workspace roots:` boot line. Installed launchers (`install.sh` wrapper / `install.ps1` `kervan-web.cmd`) pin `KERVAN_WEB_DEFAULT_ROOTS` to `$HOME` / `%USERPROFILE%` so the launcher-default rung resolves; `deploy/systemd/kervan-web-gw.service` sets `Environment="KERVAN_WEB_DEFAULT_ROOTS=%h"` because it execs the binary directly and bypasses the wrapper. A root may be broad (the installed launcher default is the user's home), but **admission is narrow**: dot-prefixed path segments (`~/.ssh`, `~/.aws`) and the Kervan state root (`.kervan`) are refused with `4403` / `workspace-not-allowed:sensitive` even when they sit inside an allowed root; the browser error names the config knobs, not host paths (#941).
- `KERVAN_WAKE_WEBHOOK_TOKEN` — wake webhook listener bearer token (env only, never in config files); unset or empty = every request rejected
- `KERVAN_CONFIG_PATH` — explicit config file path override (takes highest precedence across core, CLI, and gateways); the value is trimmed, blank = unset
- `KERVAN_HOME` — **the state root**, and the only override of it (`~/.kervan` default) across core, CLI and every surface that resolves it through the shared helper: the daemon, `ts-ipc`, the `/telegram` launcher, the telegram, feishu and WhatsApp gateways (pid/log, plus WhatsApp's linked-device credentials) and the web data channel. WhatsApp credentials written by a pre-#705 release in `~/.kervan/whatsapp-auth` are **adopted once, by moving the directory** into the state root, so relocating the root does not cost a re-link; when the two roots sit on different filesystems the move is refused and logged (never a silent second credential root). The `/voice` whisper model follows the state root too, with a read-only fallback to the model already sitting in `~/.kervan/models`, and `WHISPER_MODEL` still wins; when no override, state root or home resolves, `/voice` refuses and names those two variables instead of printing a cwd-relative download path. The value is trimmed everywhere (the shared `kervanHomeOpt()` TS helper and the Rust resolver), blank = unset, so a whitespace-padded value cannot fork a second root. Every store the daemon keeps hangs off this one root — `config.json`, sessions (`sessions/`), the home workspace (`workspace/`), memory (`memory.jsonl`), the cross-session index, wake subscriptions, projects, telemetry, cron jobs, evolution trajectories, promoted skills, mesh identity — so `KERVAN_HOME=/srv/kervan` moves all of it and touches nothing in the real home (#371, #669). When neither `KERVAN_HOME` nor `HOME`/`USERPROFILE` resolves (`env -i`, a bare systemd unit, a cron entry without `HOME`) there **is no** state root: the daemon seeds nothing and its writes fail visibly, rather than inventing `/tmp/.kervan` or a cwd-relative `./.kervan` that any local process could pre-create with symlinks (#669). Guards and `~` expansion are the one exception — they mean the operator's real home (`$HOME`), never the relocated state root, and a `~` path with no resolvable home is refused rather than left as a cwd-relative name (only a bare `~` is expanded — `~user` is refused rather than mapped onto the operator's own home)
- `KERVAN_CAS_FORCE_REHASH` — set to exactly `1` to bypass the CAS publish-side hash memo (see "CAS deliverables & catalog registration" below): every publish re-hashes from the bytes instead of reusing memoized digests. Default unset (memo hits allowed). A distrust/forensics escape hatch — recomputed digests still refresh the memo, so unsetting the knob resumes normal hits
- `KERVAN_SOCKET_DIR` — rendezvous directory holding local-socket discovery metadata, honored first by `paths::socket_dir()` (core) and `getSocketDir()` (CLI/gateways) on every platform; non-blank wins verbatim. Lets `deploy/windows/install.ps1` pin one directory so a LocalSystem service and the user's CLI meet on the same pipe/meta. Unset, unix behavior is unchanged (Linux's preferred flat fixed socket stays `$XDG_RUNTIME_DIR`-rooted)
- `KERVAN_DAEMON_SOCKET` — client-side daemon-endpoint override honored verbatim by `team_cli/client.rs::resolve_daemon_socket()` (the `kervan-team` CLI connect path) on every platform, taking precedence over `KERVAN_SOCKET_DIR` for those connects (the daemon bind and the TS discovery surfaces keep their own resolution); non-blank wins, blank = unset. The hermetic seam that actually relocates the endpoint on Windows, where the pipe name derives from the socket file name alone and `XDG_RUNTIME_DIR` moves nothing — tests asserting offline behavior pin it to a tempdir path whose unique file name lands on a pipe nobody listens on, so the connect fails cleanly into the offline fallback. The daemon's bind side never reads it (#910)
- `KERVAN_TELEGRAM_SESSION` / `KERVAN_FEISHU_SESSION` / `KERVAN_WHATSAPP_SESSION` — shared-session tag each gateway connects under (default `home`); same key semantics as the browser's `?session=` — one distinct tag per gateway keeps gateway stream events separate from interactive sessions
- `KERVAN_CORE_BIN` — CLI's daemon-binary override: the path the CLI launches (or probes) when starting the core daemon itself, instead of `./kervan-core/target/release/kervan-core`
- `KERVAN_DEV_WORKSPACE_BIN` — explicit dev-workspace opt-in for the CLI: any non-empty value re-enables cwd-relative daemon-binary candidates and adds `<cwd>/gateways/telegram/src/gateway.ts` to the `/telegram start` script search. Unset by default: running `kervan` in an untrusted checkout can never execute a planted workspace binary or gateway script. Opted-in candidates still pass the same ownership/mode verification (#462, #1192)
- `KERVAN_VIM` — set to `1` to start the CLI readline in vi mode (same as `--vim`)
- `NODE_READLINE_VI_MODE` — Node readline vi-mode keybindings for the CLI (consumed by Node's readline when `KERVAN_VIM` activates vi mode)
- `KERVAN_DEBUG` — set to any non-empty value other than `0` to opt in to diagnostic stderr logging in the Rust API clients (endpoint URL construction and request shape); unset by default so request internals never reach logs
- `XDG_RUNTIME_DIR` — daemon socket location on Linux

Previous: [Web UI Authentication](web-ui-auth.md) | [Index](./README.md) | Next: [CLI and IPC Safety Boundaries](cli-ipc-safety.md)

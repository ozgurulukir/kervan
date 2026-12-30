# Dynamic Configuration Hot-Reload

[Home](../../README.md) > [configuration](./README.md) > **Dynamic Configuration Hot-Reload**

## Contents

- [Dynamic Configuration Hot-Reload & Runtime Mutation](#dynamic-configuration-hot-reload--runtime-mutation)
- [Interactive Commands (CLI)](#interactive-commands-cli)
- [JSON-RPC Methods](#json-rpc-methods)
- [Key Registry](#key-registry)
- [Operational Knobs & Live Atomics](#operational-knobs--live-atomics)
- [TypeScript Unified Config SDK (`kervan-ipc/config`)](#typescript-unified-config-sdk-kervan-ipcconfig)
- [See also](#see-also)

## Dynamic Configuration Hot-Reload & Runtime Mutation

Kervan allows updating models, operational knobs, tool caps, and permissions without restarting the daemon or disconnecting gateways.

### Interactive Commands (CLI)

- `/config` (or `/config show`): Print full configuration with secret credentials (`api_key`, `token`, `password`) masked.
- `/config reload`: Hot-reload `~/.kervan/config.json` from disk. Applies changes to timeouts, concurrency limits, in-memory caches, and defaults for **new** sessions immediately (already-live sessions retain their own active model until switched with `/model <name>` or `kervan model set <session> <model>`). The CLI equivalent `kervan config reload` issues the same `config.reload` IPC **without opening a session**, so it also works inside an untrusted or moved workspace — it is the recovery command that makes a fresh `kervan trust add` visible to a running daemon (see Workspace Trust). A per-session model chosen with `kervan model set <session> <model>` now survives a daemon restart: the persisted choice wins over the client/config default for that session, while an explicit `initialize` model override still wins over the persisted value (#944). Task/team model reads continue to follow the config until an explicit switch — only `session.info` is restored from the persisted choice.
- `/config set <key> <value> [--confirm]`: Atomically modify a configuration key and write it to `~/.kervan/config.json`. Dotted paths (`catalog.debounce_ms`, `network.api_timeout_secs`) are supported. The confirmation line never echoes the raw value (#465): a secret-named key prints only `[REDACTED]`, and any credential-shaped string value is masked as well.

### JSON-RPC Methods

- `config.reload`: Re-reads configuration from disk, validates JSON syntax, syncs live atomics, and broadcasts a `config/reloaded` notification. Profile edits apply on reload: `model_profiles`/`primary_profile` changes are normalized and synced into the legacy top-level fields (`model`, `context_window`, …) exactly like at startup, and a REMOVED `permissions` block resets the live permission context to the fail-safe default. For memory it applies `memory.*` config only (`apply_memory_config`); it does **not** re-read `memory.jsonl`. Use `/memory reload` (IPC `memoryReload`) to pick up hand-edits or restores of the memory file itself (#1368).
- `config.set`: Mutates a key/value pair. Privileged keys (`permissions`, `permissions.*`, `network.*`, `wake.webhook_bind`, `teams.tool_permissions`, `teams.auto_grant_worktree_root`) require `"confirm": true`. Secret keys are forbidden via IPC. Profile mutations (`primary_profile`, profile fields) sync the legacy top-level fields so the persisted file and the live state stay consistent. A key that exists but belongs to another tier (for example the global-only `mcp_allow_project_scope`) now returns a precise "writable only via the global config file" error instead of being reported as unknown; a genuinely unknown key still returns `UnknownKey`. Key matching is case-insensitive end to end: admission and application both canonicalize to lowercase, so `MAX_TURNS` or `Permissions.Mode` apply exactly like their lowercase spellings (gateway leaves are then rewritten to their serialized camelCase form, e.g. `gateways.telegram.allowedChatIds`) instead of being admitted as accepted no-ops (#1182). Permission persistence (`persist_manager_context_to_config_at`, via `persist_context_to_config_at`) runs its whole load-modify-save cycle under the config lock, so a concurrent `config.set` or trust-registry write cannot be overwritten by a stale snapshot (#1182), and live-context cloning is serialized across persisters (#1395). Setting a `mcp_*` key now reconciles the live MCP runtime with the freshly discovered, scope-filtered server set (starting/restarting/stopping slots and applying launch knobs) before broadcasting `config/reloaded`, and reports any non-reloadable specs in `non_reloadable_ignored` (#1375).

### Key Registry

Key classification (normal / privileged / secret), the tiers allowed to write each key (global file, project file, environment, `config.set`), and the expected value type live in one declarative table in `kervan-core/src/config_keys.rs`. The public helpers `is_secret_config_key`, `is_privileged_config_key`, `is_allowed_config_key`, and `PROJECT_OVERRIDABLE_KEYS` all derive from it, so adding a key is a single row rather than four edits that can drift. Guard tests in `config_key_consistency_tests.rs` assert the registry agrees with the legacy helpers and that every project-writable key has a working apply arm.

### Operational Knobs & Live Atomics

The following caps update immediately at runtime across all in-flight and future turns:

- `max_parallel_tools` (`config::max_parallel_tools()`)
- `bash_max_timeout_ms` (`config::bash_max_timeout_ms()`)
- `tool_output_threshold_chars` (`config::tool_output_threshold()`)
- `project_instructions_max_total_bytes` / `project_instructions_max_file_bytes`
  (`config::project_instructions_max_total_bytes()` /
  `config::project_instructions_max_file_bytes()`)

## TypeScript Unified Config SDK (`kervan-ipc/config`)

All TypeScript surfaces (`ts-ipc`, `gateways/telegram`, `gateways/feishu`, `gateways/whatsapp`, `gateways/web`) share a single canonical configuration module exported from `kervan-ipc/config` (`ts-ipc/config.ts`).

- **Typed Models**: Full parity with Rust `KervanConfig` and gateway sub-sections (`KervanConfig`, `ModelProfile`, `TelegramConfig`, `FeishuConfig`, `WhatsAppConfig`, `WebConfig`, `WakeConfig`, etc.).
- **Operations**:
  - `kervanHomeOpt()` / `brandHomeOpt()`: the TypeScript half of `brand_home::home_opt()` (#669) — `KERVAN_HOME` (trimmed; blank = unset), else `.kervan` under a trimmed `HOME`, else `USERPROFILE`, else `null`. Deliberately `Option`-shaped and env-only: `os.homedir()` would resolve a root the daemon does not use, and no `.`-relative fallback exists.
  - `configPath(customPath?)`: Standardized resolution (`customPath` > `KERVAN_CONFIG_PATH` > `KERVAN_HOME/config.json` > `~/.kervan/config.json`). With no state root it returns the **empty string** (#669), so nothing can read or write a cwd-relative `./.kervan/config.json`.
  - `loadConfig(customPath?)`: Safe deserialization, automatic profile normalization, and gateway configuration mapping. The empty path is a read-nothing sentinel: defaults apply, and `strict` only governs a readable-but-corrupt file.
  - `saveConfig(config, customPath?)`: Atomic `.tmp` file write with strict `0600` permissions on Unix. With no state root it **throws** instead of writing into the process cwd (#669); an explicit `customPath` is still honored.
  - `resolveApiKey(config, profileName?)`: Credential resolution matching Rust core precedence (profile key > legacy key > provider environment variables).
  - `maskSecretValues(config)`: Recursive masking for API keys, tokens, secrets, and passwords. Single-sourced in `ts-ipc/mask.ts` (#465) and shared by onboard, `/model` and `/config`: a value reveals at most 4 characters (2 per side) and only when it is at least 12 chars long — shorter values render as a full-length star mask. Masking never short-circuits on the mask marker (it is a length-preserving star fill, so `maskSecret(maskSecret(x)) == maskSecret(x)` while a secret containing a literal `****` is still masked), and values are also masked by SHAPE, not only by property name: provider keys, JWTs, chat bot tokens, long hex digests and URLs carrying embedded credentials are masked under any key.

## See also

- [Multi-agent teams](../teams/README.md)
- [Usage guide](../usage/README.md)
- [Permission system](../permissions/README.md)
- [Features & command reference](../features/README.md)

Previous: [Project-Local Overrides](project-overrides.md) | [Index](./README.md) | Next: [Bundled Skills](bundled-skills.md)

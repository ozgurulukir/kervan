# Dynamic Configuration Hot-Reload

[Home](../../README.md) > [internals](./README.md) > **Dynamic Configuration Hot-Reload**

## 10. 🔄 Dynamic Configuration Hot-Reload & Runtime Mutation Engine

Kervan allows updating models, operational knobs, tool caps, and permissions without restarting the daemon process or disconnecting gateways (`telegram`, `feishu`, `whatsapp`, `web`):

1. **Thread-Safe Live Atomics (`config.rs`)**:
   - `TOOL_OUTPUT_THRESHOLD`, `BASH_MAX_TIMEOUT_MS`, and `MAX_PARALLEL_TOOLS` are backed by process-global `AtomicUsize` and `AtomicU64` atomics.
   - Mutated values update atomically and are immediately observed across in-flight and future tool calls via `set_tool_output_threshold()`, `set_bash_max_timeout_ms()`, and `set_max_parallel_tools()`.

2. **Non-Blocking Reader-Writer Lock (`SharedState.kervan_config`)**:
   - `SharedState.kervan_config` is wrapped in `Arc<std::sync::RwLock<KervanConfig>>`.
   - Access is mediated through `shared.config()`, which acquires a short-lived read lock, clones the configuration struct, and immediately drops the lock. No lock guard is ever held across async `.await` points or file I/O operations, strictly enforcing Kervan's concurrency invariants.
   - Dynamic reload syncs the shared `PermissionManager` in-place (`pm.set_context(perms)`) and updates `MemoryStore` decay parameters without replacing the shared `Arc` pointers held by active team engines or sub-agents.

3. **JSON-RPC IPC Mutation & Hot-Reload (`config.reload` / `config.set`)**:
   - `config.reload`: Re-reads the daemon's **startup config path** — `--config` > `KERVAN_CONFIG_PATH` > state root, carried in `SharedState.config_path` and reported pre-handshake as `health.config_path` — validates JSON syntax, updates atomics and in-memory caches, and broadcasts a `config/reloaded` notification. Non-reloadable fields (e.g. `wake.webhook_bind`, `openai_base_url`) are ignored and reported in `non_reloadable_ignored`. It never re-resolves a fresh default that could diverge from the running daemon (#942).
   - `memoryReload` (`/memory reload`): separate from `config.reload` — re-reads each registered `memory.jsonl` from disk via `MemoryStore::reload_from_disk` under the persist lock, swapping entries atomically (file wins, no merge) and clearing degraded state on success. A store whose read fails keeps its entries and reports the error; `config.reload` continues to apply `memory.*` config only and never re-reads the memory file (#1368).
   - `config.set`: Atomically modifies a configuration key via dotted-path notation (`apply_json_path`) in that same `SharedState.config_path`, persists to disk via atomic temp file swap (`.json.tmp` rename with `0600` permissions), and updates in-memory atomics. `trust.add`/`trust.revoke` and `telemetry.setEnabled` use the same path (#942). For `mcp_*` keys it also runs `reload_mcp_reconcile` (the same discovery + live slot reconcile as `config.reload`) before broadcasting `config/reloaded`, so the event reflects an applied MCP runtime; invalid specs are returned in `non_reloadable_ignored` (#1375).
   - **Security Guarantees**: Secret keys (`api_key`, `token`, `secret`, `password`) are strictly forbidden from modification over IPC (`ConfigMutationError::SecretNotAllowed`). Privileged configuration keys (`permissions.*`, `network.*`, `wake.webhook_bind`, `teams.tool_permissions`, `teams.auto_grant_worktree_root`) fail closed unless an explicit `confirm: true` (or `--confirm`) flag is passed. All response envelopes mask secret values.

---

Previous: [Catalog Ecosystem & DAG Scheduler](catalog-ecosystem.md) | [Index](./README.md) | Next: [TypeScript Unified Config SDK](ts-config-sdk.md)

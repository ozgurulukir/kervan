# Function-length census (advisory)

Companion to the [file-length ratchet](FILE-LENGTH.md). The ratchet caps **files**;
this census makes **functions** visible without enforcing anything. It is a
non-blocking snapshot for prioritising the splits tracked in #608 — a
function-level ratchet needs a per-language extractor, a grandfathered baseline
and CI wiring before it can be enforced.

Snapshot: 2026-11-22, generated from `master` (`938c66e`).

## Regenerating

The queries use the `ast-sql` skill (schema and setup in
`~/.config/opencode/skills/ast-sql/SKILL.md`). From the repo root:

```bash
RUST_SQL="SELECT file_path, name, (end_row - start_row + 1) AS lines
FROM ast
WHERE node_type = 'function_item' AND name IS NOT NULL AND lines >= 200
ORDER BY lines DESC LIMIT 25"

bun ~/.config/opencode/skills/ast-sql/ast-sql.ts \
  --glob 'kervan-core/src/**/*.rs' --sql "$RUST_SQL"

TS_SQL="SELECT file_path, name, (end_row - start_row + 1) AS lines
FROM ast
WHERE node_type IN ('function_declaration', 'method_definition')
AND name IS NOT NULL AND lines >= 150
ORDER BY lines DESC LIMIT 15"

bun ~/.config/opencode/skills/ast-sql/ast-sql.ts \
  --glob 'ts-ipc/**/*.ts' --lang ts --sql "$TS_SQL"
```

The parser reports some ERROR nodes for Rust (grammar/dialect mismatch); the
function spans below were cross-checked against the source.

## Rust — functions ≥ 200 lines

| Function                           | File                                                      | Lines |
| ---------------------------------- | --------------------------------------------------------- | ----: |
| `handle_shared_client`             | `kervan-core/src/shared_client/mod.rs`                    |   909 |
| `run_query_loop`                   | `kervan-core/src/engine/query_loop.rs`                    |   843 |
| `main`                             | `kervan-core/src/main.rs`                                 |   789 |
| `handle_mesh_cli`                  | `kervan-core/src/mesh_cli.rs`                             |   630 |
| `execute_dag`                      | `kervan-core/src/engine/team/executor.rs`                 |   461 |
| `handle_client`                    | `kervan-core/src/main.rs`                                 |   374 |
| `execute_single_agent`             | `kervan-core/src/engine/team/executor.rs`                 |   357 |
| `maybe_persist_agent_artifact`     | `kervan-core/src/engine/team/deliverables.rs`             |   306 |
| `scm_team_spawn_and_run`           | `kervan-core/src/shared_client/team.rs`                   |   306 |
| `submit_message_with_attachments`  | `kervan-core/src/engine/query_engine.rs`                  |   300 |
| `ingest_stream_events`             | `kervan-core/src/engine/stream_ingest.rs`                 |   300 |
| `call`                             | `kervan-core/src/tools/builtins/todo_write_tool.rs`       |   286 |
| `execute_parallel`                 | `kervan-core/src/engine/team/executor.rs`                 |   285 |
| `cmd_catalog_list`                 | `kervan-core/src/team_cli/catalog_cli/list.rs`            |   282 |
| `cmd_catalog_inspect`              | `kervan-core/src/team_cli/catalog_cli/inspect.rs`         |   275 |
| `execute`                          | `kervan-core/src/engine/team/executor.rs`                 |   248 |
| `handle_incoming_connection_inner` | `kervan-core/src/mesh/transport.rs`                       |   241 |
| `parse_cli_options`                | `kervan-core/src/startup.rs`                              |   241 |
| `execute_remote_subagent`          | `kervan-core/src/engine/team/remote_dispatch/dispatch.rs` |   232 |
| `execute_tool_turn`                | `kervan-core/src/engine/query_loop.rs`                    |   231 |
| `call`                             | `kervan-core/src/tools/builtins/unified_search_tool.rs`   |   222 |
| `call`                             | `kervan-core/src/tools/builtins/evolve_tool.rs`           |   220 |
| `call`                             | `kervan-core/src/tools/builtins/cron_tool.rs`             |   214 |
| `cmd_catalog_tail`                 | `kervan-core/src/team_cli/catalog_cli/tail.rs`            |   206 |
| `install_and_notify_lifecycle`     | `kervan-core/src/engine/fixture/globals.rs`               |   204 |

Note: `run_query_loop` is at `query_loop.rs:103` (the issue text says `:91`).

## TypeScript — functions ≥ 150 lines

| Function            | File                                 | Lines |
| ------------------- | ------------------------------------ | ----: |
| `main`              | `ts-ipc/cli.ts`                      |  1651 |
| `handleLine`        | `ts-ipc/cli.ts`                      |   459 |
| `buildCommandTable` | `ts-ipc/cli/commandTable.ts`         |   275 |
| `runOnboard`        | `ts-ipc/onboard.ts`                  |   241 |
| `formatToolResult`  | `ts-ipc/cli/toolResultFormatting.ts` |   231 |
| `handleCatalog`     | `ts-ipc/gateway/commandBridge.ts`    |   192 |
| `loadConfig`        | `ts-ipc/config.ts`                   |   185 |
| `subscribeToEvents` | `ts-ipc/tui/ipc.ts`                  |   183 |
| `runDoctor`         | `ts-ipc/cli.ts`                      |   175 |
| `handleGatewayMesh` | `ts-ipc/gateway/commands/mesh.ts`    |   165 |

`ts-ipc/cli.ts::main` (1651 lines) is the largest function in the repository and
was not listed in #608 — the CLI is a stronger first split candidate than any of
the Rust functions above, and `handleLine` in the same file is the obvious first
extraction (pure dispatch, already partly table-driven via `commandTable.ts`).

## Suggested order

1. `ts-ipc/cli.ts` — extract `handleLine` consumers behind the existing command
   table; then shrink `main`.
2. `engine/query_loop.rs::run_query_loop` — pair with #600's `TurnRetryState`
   extraction rather than splitting twice.
3. `shared_client/mod.rs::handle_shared_client` — route-table dispatch, similar
   shape to the CLI work.
4. Only after those land should a function-level ratchet be considered; this
   census is the grandfathered baseline.

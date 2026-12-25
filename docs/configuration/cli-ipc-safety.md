# CLI and IPC Safety Boundaries

[Home](../../README.md) > [configuration](./README.md) > **CLI and IPC Safety Boundaries**

## CLI and IPC safety boundaries (#1192)

- `/shutdown` asks the daemon to stop over IPC first. The SIGKILL fallback is only considered after that graceful request: the CLI must find a regular, user-owned rendezvous meta file whose validated fields name the connected socket, and the pid's `/proc/<pid>/cmdline` must identify a Kervan daemon (`kervan-core`, or `kervan` with `--daemon`). On non-Linux hosts, or where `/proc` is unavailable, the graceful RPC is the only path — no blind signal to an unvalidated pid.
- `/telegram start` never searches the current directory for `gateways/telegram/src/gateway.ts` unless `KERVAN_DEV_WORKSPACE_BIN` is set. Every chosen script, including the dev-workspace one, must pass `verifyCoreBinary` (regular file, owned by the invoking uid, not group/other-writable) before spawn.
- `evolution.export { path }` may only write under the resolved state root or the session cwd. Paths are resolved without traversing symlinks; traversal outside those roots, empty/NUL paths, and unresolvable paths are refused with a typed error and an `evolution.export.rejected` lifecycle log entry.

Previous: [MCP Servers](mcp-servers.md) | [Index](./README.md) | Next: [5-Tier Configuration Hierarchy](hierarchy.md)

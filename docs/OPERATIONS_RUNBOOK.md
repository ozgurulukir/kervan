# Kervan Operations Runbook

This guide is for developers and operators running Kervan from a clean
checkout. Commands target Linux and macOS; run the Linux commands inside WSL2
on Windows.

## Installation Verification

Install the prerequisites: Git, Rust 1.96 or newer, Node.js 22 or newer, npm, and
`jq` for state inspection.

```bash
./install.sh
kervan --version
```

Expected output is `kervan 3.0.0`. Start a smoke session with `kervan`, then
exit with `/exit`. No provider credential is required for the version check, but
an API key is required to send a model request.

## Daemon Restart

The daemon persists active sessions on graceful shutdown. Restart the service
and reconnect from the same project directory:

```bash
if [ "$(uname -s)" = "Darwin" ]; then
  launchctl kickstart -k "gui/$(id -u)/com.kervan.daemon"
else
  systemctl --user restart kervan
  systemctl --user is-active kervan
fi
```

Expected Linux output is `active`. On macOS verify with
`launchctl list | grep kervan`.

## Stale Socket Recovery

Do not delete a socket merely because it exists. First inspect the daemon:

```bash
if [ "$(uname -s)" = "Darwin" ]; then
  launchctl list | grep kervan
  ls -la /tmp/kervan-sockets/kervan.sock
else
  systemctl --user status kervan
  ls -la "$XDG_RUNTIME_DIR/kervan.sock"
fi
```

If no daemon is running and the socket is stale, stop the service, remove only
the confirmed stale socket, and start it again:

```bash
if [ "$(uname -s)" = "Darwin" ]; then
  launchctl stop com.kervan.daemon
  rm -f /tmp/kervan-sockets/kervan.sock
else
  systemctl --user stop kervan
  rm -f "$XDG_RUNTIME_DIR/kervan.sock"
fi
if [ "$(uname -s)" = "Darwin" ]; then
  launchctl start com.kervan.daemon
else
  systemctl --user start kervan
fi
```

Expected output is a running service and a newly created socket. `IpcServer`
also probes existing sockets and refuses to replace a live daemon.

## Gateway Authorization

Configure only placeholder-free, real allowlist IDs in the private config.
Empty Feishu allowlists reject all inbound chats; Telegram and WhatsApp must
also be restricted to intended users/chats. Restart the gateway after changing
configuration and verify an authorized test message succeeds while an
unauthorized message receives no tool execution.

Never put bot tokens or API keys in this document, shell history, issues, or
test fixtures. Credentials are stored in `~/.kervan/config.json` and the local
WhatsApp auth directory; protect both with owner-only permissions.

## Cron Recovery

Cron state is stored in `~/.kervan/cron.json`. Inspect it without editing:

```bash
jq . ~/.kervan/cron.json
```

If the file is malformed, preserve it for diagnosis, restore the last valid
backup, and restart the daemon. Cron writes use temporary-file replacement so
an interrupted write leaves the previous target intact.

## Corrupted State

Stop the daemon before moving a damaged state file. Keep the original and
restore the newest valid backup:

```bash
if [ "$(uname -s)" = "Darwin" ]; then
  launchctl stop com.kervan.daemon
else
  systemctl --user stop kervan
fi
mv ~/.kervan/cron.json ~/.kervan/cron.json.corrupt
if [ "$(uname -s)" = "Darwin" ]; then
  launchctl start com.kervan.daemon
else
  systemctl --user start kervan
fi
```

Expected output is a running daemon with no recovered jobs from the renamed
file. Do not delete session files until a backup has been copied elsewhere.

## Rebrand Cutover (one-time, v3.0.0)

Version 3.0.0 renames the product identity: binaries, the `~/.kervan` home,
socket name, env prefix (`KERVAN_*`), mesh URN namespace (`urn:kervan:`), and
mDNS service type all change. Persisted state is migrated by a one-time,
daemon-stopped script (ADR #228):

```bash
systemctl --user stop kervan            # stop the gateway units too
scripts/rebrand-cutover.sh --dry-run    # print the plan, change nothing
scripts/rebrand-cutover.sh --yes        # apply
```

The script verifies no daemon process is running, rewrites `urn:baoclaw:`
URNs in `mesh_identity.json`, `mesh_peers.json`, and `memory.jsonl` (each is
backed up to `*.pre-rebrand` first), truncates the disposable live-event feed
and mailbox journal, renames `~/.baoclaw` to `~/.kervan`, and then prints the
remaining manual steps (rebuild + `./install.sh`, swap the systemd units,
verify). It is idempotent: re-running on a cut-over node does nothing, and
backups are never taken twice.

Notes:

- Per-project workspace state (`<project>/.baoclaw/`) is not migrated. The
  daemon rebuilds `<project>/.kervan/` on its next run; pre-flip catalog URNs
  stop resolving, so find deliverables by content SHA or re-scan the project.
- `sessions/`, `evolution/`, and `cron.json` stay frozen; URNs inside them do
  not resolve under the new namespace (accepted, ADR §4).
- Cut over HQ and the laptop in the same session. Peers still on the
  pre-rebrand build fail the mesh handshake until they upgrade (ADR §5).
- Rollback: restore the `*.pre-rebrand` backups, move `~/.kervan` back, and
  re-run the pre-rebrand binaries.

## Sandbox Limitations

`--sandbox bwrap` and `--sandbox docker` provide stronger isolation when the
backend is installed. `--sandbox none` runs commands directly on the host and
must be treated as privileged. Unsupported or unknown modes fail rather than
silently selecting direct execution. Process-group cleanup for grandchildren
is not guaranteed after cancellation.

## Diagnostics

Collect only redacted diagnostics:

```bash
kervan --version
if [ "$(uname -s)" = "Darwin" ]; then
  launchctl list | grep kervan
else
  systemctl --user status kervan
  journalctl --user -u kervan --since "15 minutes ago" --no-pager
fi
```

Do not attach prompts, tool output, session files, provider responses, or
credentials. Local logs rotate at 5 MiB with three retained files.

## See also

- [Release process](RELEASE.md)
- [Daemon migration](DAEMON_MIGRATION.md)
- [Usage guide](USAGE.md)

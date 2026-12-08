# Kervan Operations Runbook

This guide is for developers and operators running Kervan from a clean
checkout. Commands target Linux and macOS; on Windows either run the Linux
commands inside WSL2, or use the native `KervanDaemon` service path in
[`deploy/windows/README.md`](../deploy/windows/README.md).

## Installation Verification

Install the prerequisites: Git, Rust (the version pinned in `rust-toolchain.toml`;
rustup installs it on the first `cargo` call), Node.js 22 or newer, npm, and
`jq` for state inspection.

```bash
./install.sh
kervan --version
```

Expected output is `kervan 2026.12.0`. Start a smoke session with `kervan`, then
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
  # Detached daemons write to <state root>/logs/daemon.log instead of journald.
  tail -n 200 "${KERVAN_HOME:-$HOME/.kervan}/logs/daemon.log" 2>/dev/null
fi
```

Do not attach prompts, tool output, session files, provider responses, or
credentials. Detached logs rotate at 8 MiB across three generations (`.1`..`.3`).

## Enabling the Trust Gate

Fresh installs seed `trust_gate.enabled=true` when `config.json` is first
created (#890). Existing installs whose config omits `trust_gate` or sets
`enabled: false` stay in **shadow mode** (`trust_gate.enabled=false`):
nothing blocks, and every untrusted workspace the daemon sees only leaves a
`workspace.untrusted` audit record on the fleet event feed. This procedure
turns enforcement on for an existing fleet (the trust model itself is
documented in [`SECURITY.md`](../SECURITY.md); mechanics in
[INTERNALS.md](INTERNALS.md) §14).

**(a) Observe in shadow.** Run the current fleet in shadow mode for a while
and review what the gate saw: open the web gateway's Fleet activity panel —
`workspace.untrusted` rows carry a ⚠️ badge with the canonical path in the
tooltip — or read the feed directly:

```bash
grep workspace.untrusted ~/.kervan/events/live.jsonl
```

Every path listed here is a workspace that enforcement would refuse; make
sure each one you expect is the real workspace root (the canonical
git-toplevel), not a moved or re-pointed checkout.

**(b) Pre-seed the registry.** Grant trust to the workspaces you verified.
The one-shot CLI defaults to **`full`**; pass `--scope read-only` explicitly
for least privilege (the IPC and web-card grant path defaults to
`read-only` instead):

```bash
kervan trust list
kervan trust add /srv/repo --scope full
kervan trust add /srv/tools --scope read-only
```

**(c) Enable enforcement.** Set the flag in the **global** config (repo-local
config cannot carry it — `trust_gate` is global-config-only):

```json
{ "trust_gate": { "enabled": true } }
```

then make the running daemon pick it up: `kervan config reload` (it issues
the `config.reload` IPC without opening a session, so it also works from an
untrusted or moved workspace), `/config reload` inside an interactive
`kervan` session, or a daemon restart. Registry entries added via the CLI
also need this reload — unlike web-card/IPC grants, which refresh the
daemon's live view instantly.

**(d) Verify enforcement.** From an untrusted cwd, a new session must fail
closed instead of opening:

```bash
cd /tmp/not-trusted && kervan          # one-shot CLI refuses the workspace
cd /tmp/not-trusted && kervan config reload   # still works: opens no session
```

Expect the structured deny (`code: workspace_untrusted`) with the canonical
path and remediation; the daemon keeps serving already-trusted workspaces.
A foreground restart in an untrusted workspace shows the interactive trust
card whose safe default is **Exit** — Enter/EOF/unknown all exit.

**(e) Rollback.** Flip the flag off and reload (`/config reload` or daemon
restart) — enforcement stops immediately; the registry is untouched:

```json
{ "trust_gate": { "enabled": false } }
```

A refused gateway or tab recovers on its next reconnect; revoked/renamed
entries can be dropped with `kervan trust revoke <path|sha256>`.

## Dependency Automation (Dependabot)

Three layers run on the repository (`.github/dependabot.yml` + repo settings):

- **Alerts** — always on; vulnerable dependencies surface in the Security tab.
- **Security updates** — enabled in repo settings; Dependabot opens auto-PRs
  for alerts whenever a patched version is reachable from the declared
  requirements.
- **Version updates** — weekly; minor+patch grouped into one PR per ecosystem
  (`cargo` @ `kervan-core`, `npm` @ root workspace, `github-actions`), major
  bumps stay individual for deliberate review.

Alert triage flow: bump the dependency if a patched version is reachable;
remove or replace the dependency when its parent pins it below the patch
(#238 replaced the blocked `docx-rs` chain with the internal `docx_extract`).
Accepted risks (dev-scope, no upstream path — e.g. `minimatch` < 11) are
recorded in the sweep history and re-checked each round.

Rust-side bumps require rebuild + daemon/gateway restart after merge (see
Daemon Restart); npm-side bumps ship via `./install.sh`.

## See also

- [Release process](RELEASE.md)
- [Usage guide](USAGE.md)

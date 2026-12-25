# Authorization & Diagnostics

[Home](../../README.md) > [operations](./README.md) > **Authorization & Diagnostics**

## Contents

- [Gateway Authorization](#gateway-authorization)
- [Cron Recovery](#cron-recovery)
- [Corrupted State](#corrupted-state)
- [Sandbox Limitations](#sandbox-limitations)
- [Diagnostics](#diagnostics)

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

Previous: [Kervan Operations Runbook](runbook-startup.md) | [Index](./README.md) | Next: [Enabling the Trust Gate & Dependabot](trust-gate-and-dependabot.md)

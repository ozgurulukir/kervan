# Verifying the Daemon

[Home](../../README.md) > [usage](./README.md) > **Verifying the Daemon**

## Contents

- [6. Verifying the daemon Is Running](#6-verifying-the-daemon-is-running)
- [Linux](#linux)
- [macOS](#macos)
- [Windows](#windows)
- [Where are the logs?](#where-are-the-logs)

## 6. Verifying the daemon Is Running

### Linux

```bash
ls -la $XDG_RUNTIME_DIR/kervan.sock
systemctl --user status kervan
```

### macOS

```bash
ls -la /tmp/kervan-sockets/kervan.sock
launchctl list | grep kervan
```

### Windows

```powershell
Get-Service KervanDaemon
# LocalSystem service rendezvous dir (CurrentUser mode uses %TEMP%\kervan-sockets)
Get-Content 'C:\ProgramData\kervan\sockets\kervan.json'
node C:\path\to\kervan\ts-ipc\dist\kervan.mjs health
```

Run the probe from an elevated terminal unless the install pinned your SID
(`KERVAN_PIPE_CLIENT_SID`, #906): the LocalSystem daemon's pipe DACL admits
only Administrators tokens plus that SID, so other standard-session connects
fail with `connect EPERM`.

### Where are the logs?

- **systemd user unit (`JOURNAL_STREAM` / `INVOCATION_ID` set)**: `kervan-core --daemon` keeps stderr attached to journald instead of diverting it to tmpfs, so `journalctl --user -u kervan.service --since -1h` shows daemon logs directly (`log_sink: "journal"`).
- **Detached / non-systemd daemon (including Windows Service)**: stderr writes to `<state root>/logs/daemon.log` (`$KERVAN_HOME/logs/daemon.log` or `~/.kervan/logs/daemon.log`), rotated on startup and lazily past 8 MiB during `health` / `sessionsList` probes across 3 generations (`.1`..`.3`) — never `/run/.../kervan.log` tmpfs.
- Run `kervan doctor` or inspect `health` / `sessionsList` (`log_sink`, `log_path`, `log_bytes`, `log_rotated_at`) to see the active sink and size.

---

Previous: [Useful Slash Commands](slash-commands.md) | [Index](./README.md) | Next: [Directory Layout](directory-layout.md)

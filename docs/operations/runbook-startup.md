# Kervan Operations Runbook

[Home](../../README.md) > [operations](./README.md) > **Kervan Operations Runbook**

This guide is for developers and operators running Kervan from a clean
checkout. Commands target Linux and macOS; on Windows either run the Linux
commands inside WSL2, or use the native `KervanDaemon` service path in
[`deploy/windows/README.md`](../../deploy/windows/README.md).

## Installation Verification

Install the prerequisites: Git, Rust (the version pinned in `rust-toolchain.toml`;
rustup installs it on the first `cargo` call), Node.js 22 or newer, npm, and
`jq` for state inspection.

```bash
./install.sh
kervan --version
```

Expected output is `kervan 2026.12.2`. Start a smoke session with `kervan`, then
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

Previous: [Security, SolidJS Port & Verification](../smartui/security-and-verification.md) | [Index](./README.md) | Next: [Authorization & Diagnostics](runbook-diagnostics.md)

# Kervan systemd User Services (Linux)

Three user-level units cover the always-on surface: the daemon plus the two
long-running chat gateways (Telegram, Web). Each gateway runs as its own
service on purpose — gateways started with `nohup` inside a transient
`systemd-run` unit get SIGTERM'd when that unit's cgroup is cleaned up, so a
gateway must own a persistent unit to survive its starter script.

| Unit                         | Binary                               | Role                                        |
| ---------------------------- | ------------------------------------ | ------------------------------------------- |
| `kervan.service`             | `~/.kervan/bin/kervan-core --daemon` | IPC daemon (`$XDG_RUNTIME_DIR/kervan.sock`) |
| `kervan-telegram-gw.service` | `~/.local/bin/kervan-telegram`       | Telegram chat surface                       |
| `kervan-web-gw.service`      | `~/.kervan/bin/kervan-web` (Rust)    | Browser chat surface                        |

The Feishu and WhatsApp gateways are on-demand surfaces — launch them with
`kervan-feishu` / `kervan-whatsapp` when needed; they have no units by
default.

## Crash and daemon-loss policy per surface

| Gateway  | Unexpected throw / rejection                                                                                 | Daemon connection lost                                                                                                                                                                  |
| -------- | ------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Telegram | log + exit(1) — the supervised unit restarts it                                                              | exit — same restart path (`gateways/telegram/src/gateway.ts`)                                                                                                                           |
| Web      | log + stay up — documented decision; the browser surface degrades per connection                             | close each socket with 1012 so the browser reconnects (`kervan-web/src/ws_gateway.rs`)                                                                                                  |
| WhatsApp | log + stay up (`installGatewayErrorHandlers` in `ts-ipc/gateway`) — reconnect + watchdogs contain the damage | reconnect with exponential backoff (`gateways/whatsapp/src/gateway.ts`)                                                                                                                 |
| Feishu   | log + stay up (own `uncaughtException`/`unhandledRejection` handlers)                                        | reconnect with bounded exponential backoff (8 attempts, 30s cap); kill lark-cli children, remove PID file, exit(1) only when the budget is exhausted (`gateways/feishu/src/gateway.ts`) |

The unsupervised surfaces stay up on an unexpected throw because nobody
would restart them. On WhatsApp a wedged turn is bounded by the per-turn
watchdogs and the reconnect loop. Feishu has a per-turn watchdog that
releases the slot after 10 minutes without a terminal event (#599) and now
reconnects on daemon loss with bounded exponential backoff (shared
`retryDelayMs` schedule plus jitter, 8 attempts, 30s cap), re-attaching the
control channel and `stream/event` subscription on each new client. Only
when that budget is exhausted does the gateway log operator-facing, kill the
lark-cli children, remove the PID file, and exit(1) for a human to restart.

## Install

1. Build the daemon and install the tree (also produces the Telegram/Feishu/
   WhatsApp launchers the units exec):

   ```bash
   cargo build --release --locked -p kervan-core -p kervan-web
   ./install.sh
   bash scripts/install-binary.sh kervan-core/target/release/kervan-web \
     "$HOME/.kervan/bin/kervan-web"
   ```

   The Rust `kervan-web` binary replaces the retired Node/TS server (#1235);
   `install-binary.sh` sets mode 0755 so the daemon's binary guard accepts it.

2. Copy the unit files:

   ```bash
   mkdir -p ~/.config/systemd/user/
   cp deploy/systemd/kervan.service \
      deploy/systemd/kervan-telegram-gw.service \
      deploy/systemd/kervan-web-gw.service \
      ~/.config/systemd/user/
   ```

3. Reload systemd and enable the trio (login autostart):

   ```bash
   systemctl --user daemon-reload
   systemctl --user enable --now kervan kervan-telegram-gw kervan-web-gw
   ```

4. Verify:

   ```bash
   systemctl --user is-active kervan kervan-telegram-gw kervan-web-gw
   ls -la "$XDG_RUNTIME_DIR/kervan.sock"
   ```

## Web gateway auth (local override, never committed)

`kervan-web-gw.service` ships without a token. To require a bearer token on
the web surface, create a machine-local drop-in (keep it out of any
repository):

```bash
mkdir -p ~/.config/systemd/user/kervan-web-gw.service.d
cat > ~/.config/systemd/user/kervan-web-gw.service.d/override.conf <<'EOF'
[Service]
Environment=KERVAN_WEB_TOKEN=<your-random-hex>
EOF
chmod 600 ~/.config/systemd/user/kervan-web-gw.service.d/override.conf
systemctl --user daemon-reload && systemctl --user restart kervan-web-gw
```

## Restart after an upgrade

Binaries change under running units only on restart — `install.sh` copies
files, it does not restart processes:

```bash
systemctl --user restart kervan kervan-telegram-gw kervan-web-gw
```

Wait for the daemon to go `active` (and the socket to appear) before
restarting the gateways; they reconnect to `$XDG_RUNTIME_DIR/kervan.sock`.

## Verifying SIGTERM drain on the Rust web gateway (#808)

Run this once after installing the Rust `kervan-web` binary to prove a daemon
stop drains the browser surface as a clean, transient restart rather than a
failed unit. `kervan-web-gw.service` is `PartOf=kervan.service`, so stopping the
daemon unit stops the web unit too.

1. Confirm the unit execs the Rust binary and note the configured token:

   ```bash
   systemctl --user show kervan-web-gw.service -p ExecStart
   # expect: ~/.kervan/bin/kervan-web
   ```

2. In one shell, connect a real WebSocket client that prints its close code
   (`ws` is installed with the gateway tree; use the same token as the unit's
   drop-in):

   ```bash
   KERVAN_WEB_TOKEN=<your-random-hex> node --input-type=module - <<'EOF'
   import WebSocket from 'ws';
   const ws = new WebSocket(`ws://127.0.0.1:8080/ws?token=${process.env.KERVAN_WEB_TOKEN}`);
   ws.on('message', (frame) => console.log('frame', String(frame).slice(0, 120)));
   ws.on('close', (code) => { console.log('close', code); process.exit(0); });
   setTimeout(() => {}, 60000);
   EOF
   ```

3. In a second shell, stop the daemon unit and record the web unit's result:

   ```bash
   systemctl --user stop kervan.service
   systemctl --user show kervan-web-gw.service -p Result -p ExecMainStatus
   # expect: Result=success  ExecMainStatus=0
   # NOT:    Result=exit-code
   ```

4. The client must log `close 1012` and exit without an error - the browser
   classifier treats 1012 as transient and reconnects. The same contract is
   asserted without a host daemon by `tests/blackbox_conformance.rs`.

If this host has no systemd user session (`systemctl --user` is unavailable),
the equivalent direct check is: start `kervan-web --port 8080`, connect the same
client, send `kill -TERM <pid>`, and confirm the close code is 1012 and the
process exits 0. Report the missing prerequisite instead of treating it as a
pass.

## Watchdog, resource limits & task dumps (#802, #803, #806)

`kervan.service` uses `Type=notify`, `WatchdogSec=60s`, `CPUQuota=200%`, and `TasksMax=512`:

- **Notifications**: `kervan-core --daemon` sends `READY=1`, `RELOADING=1` on `config.reload`, and `WATCHDOG=1` pings over `NOTIFY_SOCKET` without external dependencies. When `NOTIFY_SOCKET` is unset (plain CLI, launchd), notifications are clean no-ops.
- **Stall coordination**: Watchdog pings pause **only** when active turns exist and every active turn has stopped streaming past `turn_stall_threshold_secs` (default `300s`). Healthy busy daemons and idle daemons keep pinging.
- **CPU / task ceilings**: `CPUQuota=200%` caps runaway multi-thread spin at two cores while leaving headroom for concurrent tool execution; `TasksMax=512` bounds forked shell/team subprocesses without starving legitimate builds. Override via a systemd drop-in for heavier hosts.
- **On-demand task dump**: `kill -USR1 <pid>` (or `SIGQUIT`) atomically overwrites `<state root>/diag/task-dump.json` (`0600`) with bounded, scrubbed session progress and `/proc/self` metrics (no prompt text or credentials).
- **Verifying without live systemd**: bind a temp Unix datagram socket at `NOTIFY_SOCKET=<path>` with `WATCHDOG_USEC=2000000` and observe `READY=1` + `WATCHDOG=1` datagrams; use `kervan diag --timeout 500` to verify pre-handshake health/fail-fast timeout behavior.

## Uninstall

```bash
systemctl --user stop kervan kervan-telegram-gw kervan-web-gw
systemctl --user disable kervan kervan-telegram-gw kervan-web-gw
rm ~/.config/systemd/user/kervan.service \
   ~/.config/systemd/user/kervan-telegram-gw.service \
   ~/.config/systemd/user/kervan-web-gw.service
rm -rf ~/.config/systemd/user/kervan-web-gw.service.d
systemctl --user daemon-reload
```

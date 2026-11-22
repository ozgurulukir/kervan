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
| `kervan-web-gw.service`      | `~/.local/bin/kervan-web`            | Browser chat surface                        |

The Feishu and WhatsApp gateways are on-demand surfaces — launch them with
`kervan-feishu` / `kervan-whatsapp` when needed; they have no units by
default.

## Crash and daemon-loss policy per surface

| Gateway  | Unexpected throw / rejection                                                                                 | Daemon connection lost                                                                                                                                                                  |
| -------- | ------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Telegram | log + exit(1) — the supervised unit restarts it                                                              | exit — same restart path (`gateways/telegram/src/gateway.ts`)                                                                                                                           |
| Web      | log + stay up — documented decision; the browser surface degrades per connection                             | notify the browser and close the socket (`gateways/web/src/server.ts`)                                                                                                                  |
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

1. Build the daemon and install the tree (also produces the gateway
   launchers the units exec):

   ```bash
   ./install.sh
   ```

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

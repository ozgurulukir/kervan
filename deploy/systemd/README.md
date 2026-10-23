# BaoClaw systemd User Services (Linux)

Three user-level units cover the always-on surface: the daemon plus the two
long-running chat gateways (Telegram, Web). Each gateway runs as its own
service on purpose — gateways started with `nohup` inside a transient
`systemd-run` unit get SIGTERM'd when that unit's cgroup is cleaned up, so a
gateway must own a persistent unit to survive its starter script.

| Unit                          | Binary                                 | Role                                         |
| ----------------------------- | -------------------------------------- | -------------------------------------------- |
| `baoclaw.service`             | `~/.baoclaw/bin/baoclaw-core --daemon` | IPC daemon (`$XDG_RUNTIME_DIR/baoclaw.sock`) |
| `baoclaw-telegram-gw.service` | `~/.local/bin/baoclaw-telegram`        | Telegram chat surface                        |
| `baoclaw-web-gw.service`      | `~/.local/bin/baoclaw-web`             | Browser chat surface                         |

The Feishu and WhatsApp gateways are on-demand surfaces — launch them with
`baoclaw-feishu` / `baoclaw-whatsapp` when needed; they have no units by
default.

## Install

1. Build the daemon and install the tree (also produces the gateway
   launchers the units exec):

   ```bash
   ./install.sh
   ```

2. Copy the unit files:

   ```bash
   mkdir -p ~/.config/systemd/user/
   cp deploy/systemd/baoclaw.service \
      deploy/systemd/baoclaw-telegram-gw.service \
      deploy/systemd/baoclaw-web-gw.service \
      ~/.config/systemd/user/
   ```

3. Reload systemd and enable the trio (login autostart):

   ```bash
   systemctl --user daemon-reload
   systemctl --user enable --now baoclaw baoclaw-telegram-gw baoclaw-web-gw
   ```

4. Verify:

   ```bash
   systemctl --user is-active baoclaw baoclaw-telegram-gw baoclaw-web-gw
   ls -la "$XDG_RUNTIME_DIR/baoclaw.sock"
   ```

## Web gateway auth (local override, never committed)

`baoclaw-web-gw.service` ships without a token. To require a bearer token on
the web surface, create a machine-local drop-in (keep it out of any
repository):

```bash
mkdir -p ~/.config/systemd/user/baoclaw-web-gw.service.d
cat > ~/.config/systemd/user/baoclaw-web-gw.service.d/override.conf <<'EOF'
[Service]
Environment=BAOCLAW_WEB_TOKEN=<your-random-hex>
EOF
chmod 600 ~/.config/systemd/user/baoclaw-web-gw.service.d/override.conf
systemctl --user daemon-reload && systemctl --user restart baoclaw-web-gw
```

## Restart after an upgrade

Binaries change under running units only on restart — `install.sh` copies
files, it does not restart processes:

```bash
systemctl --user restart baoclaw baoclaw-telegram-gw baoclaw-web-gw
```

Wait for the daemon to go `active` (and the socket to appear) before
restarting the gateways; they reconnect to `$XDG_RUNTIME_DIR/baoclaw.sock`.

## Uninstall

```bash
systemctl --user stop baoclaw baoclaw-telegram-gw baoclaw-web-gw
systemctl --user disable baoclaw baoclaw-telegram-gw baoclaw-web-gw
rm ~/.config/systemd/user/baoclaw.service \
   ~/.config/systemd/user/baoclaw-telegram-gw.service \
   ~/.config/systemd/user/baoclaw-web-gw.service
rm -rf ~/.config/systemd/user/baoclaw-web-gw.service.d
systemctl --user daemon-reload
```

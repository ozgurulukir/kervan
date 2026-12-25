# Troubleshooting

[Home](../../README.md) > [usage](./README.md) > **Troubleshooting**

## Contents

- [9. Troubleshooting](#9-troubleshooting)
- [daemon fails to start](#daemon-fails-to-start)
- [Client cannot connect to the daemon](#client-cannot-connect-to-the-daemon)
- [Lost sessions](#lost-sessions)
- [API key not taking effect](#api-key-not-taking-effect)

## 9. Troubleshooting

### daemon fails to start

```bash
# Check whether the socket file is occupied (stale socket)
ls -la /run/user/$(id -u)/kervan.sock

# If it is a stale socket (daemon dead but the file remains), delete it
rm /run/user/$(id -u)/kervan.sock

# Start again
systemctl --user restart kervan      # Linux
launchctl start com.kervan.daemon    # macOS
Start-Service KervanDaemon           # Windows
```

### Client cannot connect to the daemon

```bash
# 1. Confirm the daemon is running
systemctl --user status kervan

# 2. Confirm the socket file exists
ls -la /run/user/$(id -u)/kervan.sock

# 3. Check the logs
journalctl --user -u kervan -f                 # Linux systemd unit (journald)
tail -f ~/.kervan/logs/daemon.log              # Detached daemon (or $KERVAN_HOME/logs/daemon.log)
tail -f ~/Library/Logs/kervan-daemon.err.log   # macOS launchd
Get-EventLog -LogName Application -Source KervanDaemon  # Windows Service events
```

### Lost sessions

```bash
# Check the persistence files
ls ~/.kervan/sessions/

# Check the index
cat ~/.kervan/sessions/registry.json | python3 -m json.tool

# The daemon automatically runs load_from_disk() at startup; manual recovery is usually unnecessary
```

### API key not taking effect

1. Check `model_profiles.*.api_key` in `~/.kervan/config.json`
2. If using environment variables, check `ANTHROPIC_API_KEY` / `OPENAI_API_KEY`
3. Precedence: `api_key` in `config.json` > environment variables

---

Previous: [Workspace Fleet Management](fleet-management.md) | [Index](./README.md) | Next: [Uninstallation](uninstallation.md)

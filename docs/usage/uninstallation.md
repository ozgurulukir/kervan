# Uninstallation

[Home](../../README.md) > [usage](./README.md) > **Uninstallation**

## 10. Uninstallation

### Remove clients only (keep the daemon and configuration)

```bash
rm ~/.local/bin/kervan* ~/.local/bin/kervan-team
rm -rf ~/.kervan/ts-ipc ~/.kervan/gateways
```

### Full uninstall

```bash
# 1. Stop and remove the service
systemctl --user stop kervan
systemctl --user disable kervan
rm ~/.config/systemd/user/kervan.service
systemctl --user daemon-reload

# 2. Delete the install directory and configuration
rm -rf ~/.kervan/
rm ~/.local/bin/kervan*
```

---

Previous: [Troubleshooting](troubleshooting.md) | [Index](./README.md) | Next: [Further Documentation](further-documentation.md)

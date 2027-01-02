# Kervan launchd Service (macOS)

## Installation

1. Build and install the daemon to `~/.kervan/bin/kervan-core`:

   ```bash
   cd ~/Kervan
   cargo build --release --bin kervan-core
   bash scripts/install-binary.sh kervan-core/target/release/kervan-core ~/.kervan/bin/kervan-core
   ```

2. Copy the plist:

   ```bash
   cp deploy/launchd/com.kervan.daemon.plist ~/Library/LaunchAgents/
   ```

3. Replace `YOUR_USERNAME` in the plist:

   ```bash
   sed -i '' "s/YOUR_USERNAME/$(whoami)/g" ~/Library/LaunchAgents/com.kervan.daemon.plist
   ```

4. Load and start the service:

   ```bash
   launchctl load ~/Library/LaunchAgents/com.kervan.daemon.plist
   launchctl start com.kervan.daemon
   ```

5. Verify:

   ```bash
   ls -la /tmp/kervan-sockets/kervan.sock
   tail -f ~/Library/Logs/kervan-daemon.err.log
   ```

## Uninstall

```bash
launchctl unload ~/Library/LaunchAgents/com.kervan.daemon.plist
rm ~/Library/LaunchAgents/com.kervan.daemon.plist
```

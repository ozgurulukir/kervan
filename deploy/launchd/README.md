# Kervan launchd Service (macOS)

## 安装步骤

1. 编译并安装 daemon 到 `~/.kervan/bin/kervan-core`：

   ```bash
   cd ~/Kervan
   cargo build --release --bin kervan-core
   bash scripts/install-binary.sh kervan-core/target/release/kervan-core ~/.kervan/bin/kervan-core
   ```

2. 复制 plist：

   ```bash
   cp deploy/launchd/com.kervan.daemon.plist ~/Library/LaunchAgents/
   ```

3. 修改 plist 中的 `YOUR_USERNAME`：

   ```bash
   sed -i '' "s/YOUR_USERNAME/$(whoami)/g" ~/Library/LaunchAgents/com.kervan.daemon.plist
   ```

4. 加载并启动：

   ```bash
   launchctl load ~/Library/LaunchAgents/com.kervan.daemon.plist
   launchctl start com.kervan.daemon
   ```

5. 验证：
   ```bash
   ls -la /tmp/kervan-sockets/kervan.sock
   tail -f ~/Library/Logs/kervan-daemon.err.log
   ```

## 卸载

```bash
launchctl unload ~/Library/LaunchAgents/com.kervan.daemon.plist
rm ~/Library/LaunchAgents/com.kervan.daemon.plist
```

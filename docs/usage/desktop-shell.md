# Desktop Shell (Experimental)

[Home](../../README.md) > [usage](./README.md) > **Desktop Shell (Experimental)**

## Desktop shell (experimental, #1240)

`kervan-desktop` is a Tauri v2 window that loads the same `ui/` bundle as
`kervan-web` and talks to `kervan-core` directly over its UDS/named-pipe IPC —
no localhost HTTP/WebSocket hop and no browser cookie flow. The daemon must be
running; the shell auto-discovers the newest live daemon (fixed socket first,
legacy meta-directory scan as fallback, same seam as the web gateway) and shows
the connection state in the window title, in the UI status line, and in the
system tray (a disabled status menu item — "Daemon connected (pid N)" or
"Daemon not connected" — plus Show/Quit; left-clicking the tray icon
shows/focuses the window; closing the window still exits the app). Window
bounds and maximized state persist across launches in
`<state root>/desktop-window.json`. Attachments use the native OS file picker
(images or PDF/DOCX, opened Rust-side; picked files are read under a 25 MB
desktop cap and then staged through the same classification and refusal
notices as the web flow — documents still cap at 10 MB there).

```bash
# Linux build prerequisites (Debian/Ubuntu): WebKitGTK 4.1 + GTK 3 dev files
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev librsvg2-dev libayatana-appindicator3-dev

npm ci
npm run build:ui                       # the bundle Tauri embeds (ui/dist)
cargo run -p kervan-desktop            # dev run (needs a display)
cargo build --release -p kervan-desktop # release binary
npm install --global @tauri-apps/cli@2.13.1 # bundle CLI, tracks the pinned tauri crate
tauri build                            # installers for this OS (see below)
```

For frontend development with the shell, run `npm run dev -w kervan-ui` (Vite
on port 5173, matching `tauri.conf.json` `devUrl`) and start the shell against
it. CI builds and bundles the shell on Linux, macOS, and Windows
(`.github/workflows/desktop.yml`): deb/rpm on Linux, app/dmg on macOS, and
msi/nsis on Windows (the explicit target list in `tauri.conf.json` — no
AppImage, whose linuxdeploy step needs FUSE the runners cannot offer
reliably), uploading each OS's bundles as workflow artifacts. Known limitation: a daemon that dies while
the shell is open flips the tray/window status on the next reconnect attempt
rather than instantly. Desktop bundles use the Kervan emblem icons in
`kervan-desktop/icons/`.

Previous: [What install.sh Installs](installer-internals.md) | [Index](./README.md) | Next: [Kervan Features & Reference](../features/capabilities.md)

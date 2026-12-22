//! `kervan-desktop`: the Tauri v2 desktop shell (#1240). It loads the shared
//! SolidJS `ui/` bundle and bridges it to `kervan-core` over the same
//! UDS/named-pipe IPC `kervan-web` uses — no extra HTTP/WebSocket hop, no
//! browser cookie flow, and no Ed25519 material in the webview.

mod attachment;
mod bridge;
mod commands;
mod frame;
mod tray;
mod window_state;

pub use bridge::{DaemonBridge, DaemonStatus};
pub use commands::BridgeState;
pub use window_state::WindowBounds;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::Manager;

/// Throttle for move/resize persistence; the close event always saves.
static LAST_SAVE: Mutex<Option<Instant>> = Mutex::new(None);
const SAVE_THROTTLE: Duration = Duration::from_millis(500);

fn capture(window: &tauri::Window) -> Option<WindowBounds> {
    let position = window.inner_position().ok()?;
    let size = window.inner_size().ok()?;
    Some(WindowBounds {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        maximized: window.is_maximized().unwrap_or(false),
    })
}

fn save_throttled(window: &tauri::Window) {
    let now = Instant::now();
    {
        let mut last = LAST_SAVE.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| now.duration_since(t) < SAVE_THROTTLE) {
            return;
        }
        *last = Some(now);
    }
    if let Some(bounds) = capture(window) {
        window_state::save(&bounds);
    }
}

/// Build and run the desktop shell. Called by the `kervan-desktop` binary.
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(BridgeState::default())
        .invoke_handler(tauri::generate_handler![
            commands::daemon_connect,
            commands::daemon_send,
            commands::daemon_close,
            commands::daemon_status,
            commands::pick_attachments
        ])
        .setup(|app| {
            // The window starts hidden (`visible: false` in tauri.conf.json)
            // so restoring bounds never flashes at the wrong rect first.
            if let Some(window) = app.get_webview_window("main") {
                if let Some(bounds) = window_state::load() {
                    let _ = window.set_position(tauri::PhysicalPosition::new(bounds.x, bounds.y));
                    let _ = window.set_size(tauri::PhysicalSize::new(bounds.width, bounds.height));
                    if bounds.maximized {
                        let _ = window.maximize();
                    }
                }
                let _ = window.show();
            }
            tray::install(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed => {
                if let Some(bounds) = capture(window) {
                    window_state::save(&bounds);
                }
            }
            tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                save_throttled(window);
            }
            _ => {}
        })
        .run(tauri::generate_context!())
        .expect("Cannot run the Kervan desktop shell because the Tauri runtime failed. To fix, check the system webview installation (WebKitGTK on Linux), then retry.");
}

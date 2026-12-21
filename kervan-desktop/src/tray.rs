//! System tray (#1240 Wave 6): the daemon status indicator outside the
//! webview. The tray menu carries a disabled status line (updated on every
//! connect/close transition via [`apply_status`]), a Show item, and Quit.
//! Left-clicking the tray icon also shows/focuses the window. Closing the
//! window still exits the app (bounds are saved on `CloseRequested` in
//! `lib.rs`); the tray is a status/control affordance, not hide-to-tray.

use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::Manager;

use crate::bridge::DaemonStatus;

pub const TRAY_ID: &str = "main-tray";
const STATUS_ITEM_ID: &str = "tray-status";
const SHOW_ITEM_ID: &str = "tray-show";
const QUIT_ITEM_ID: &str = "tray-quit";

/// One-line daemon status for the tray menu and the window title. Pure so
/// the wording is pinned by hermetic tests.
pub fn status_label(status: &DaemonStatus) -> String {
    if status.connected {
        match status.pid {
            Some(pid) => format!("Daemon connected (pid {pid})"),
            None => "Daemon connected".to_string(),
        }
    } else {
        "Daemon not connected".to_string()
    }
}

fn build_menu(app: &tauri::AppHandle, status: &DaemonStatus) -> tauri::Result<Menu<tauri::Wry>> {
    let status_item = MenuItemBuilder::with_id(STATUS_ITEM_ID, status_label(status))
        .enabled(false)
        .build(app)?;
    let show_item = MenuItemBuilder::with_id(SHOW_ITEM_ID, "Show Kervan").build(app)?;
    let quit_item = MenuItemBuilder::with_id(QUIT_ITEM_ID, "Quit").build(app)?;
    MenuBuilder::new(app)
        .items(&[
            &status_item,
            &PredefinedMenuItem::separator(app)?,
            &show_item,
            &quit_item,
        ])
        .build()
}

fn show_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Install the tray once, during setup, with the initial (disconnected)
/// status. Failures only warn: a desktop without a tray (some Linux
/// desktops) must still boot the window.
pub fn install(app: &tauri::AppHandle) {
    let status = DaemonStatus::default();
    let menu = match build_menu(app, &status) {
        Ok(menu) => menu,
        Err(error) => {
            tracing::warn!("cannot build the desktop tray menu: {error}");
            return;
        }
    };
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip("Kervan")
        .on_menu_event(|app, event| match event.id().as_ref() {
            SHOW_ITEM_ID => show_window(app),
            QUIT_ITEM_ID => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    if let Err(error) = builder.build(app) {
        tracing::warn!("cannot install the desktop tray icon: {error}");
    }
}

/// Push a status snapshot to both indicators: the window title and the tray
/// menu's status line. Called on connect success/failure and on close; a
/// daemon that dies silently is picked up by the next reconnect attempt,
/// which routes through the same connect path.
pub fn apply_status(app: &tauri::AppHandle, status: &DaemonStatus) {
    let label = status_label(status);
    if let Some(window) = app.get_webview_window("main") {
        if let Err(error) = window.set_title(&format!("Kervan — {label}")) {
            tracing::warn!("cannot set desktop window title: {error}");
        }
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Ok(menu) = build_menu(app, status) {
            if let Err(error) = tray.set_menu(Some(menu)) {
                tracing::warn!("cannot update the desktop tray menu: {error}");
            }
        }
    }
}

#[cfg(test)]
#[path = "tray_tests.rs"]
mod tests;

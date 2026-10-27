//! Terminal raw mode and alternate screen lifecycle management.

use crossterm::{
    cursor::{Hide, Show},
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, size, EnterAlternateScreen, LeaveAlternateScreen,
    },
};
use std::io::{stdout, Stdout, Write};

/// RAII guard ensuring terminal raw mode, alternate screen, and cursor visibility
/// are cleanly restored on drop (even during unwinds or errors).
pub struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    /// Enter raw mode and switch to alternate screen.
    pub fn enter() -> Result<Self, String> {
        enable_raw_mode().map_err(|e| format!("Failed to enable raw mode: {e}"))?;
        let mut out = stdout();
        if let Err(e) = execute!(out, EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(format!("Failed to enter alternate screen: {e}"));
        }
        let _ = out.flush();
        Ok(Self { active: true })
    }

    /// Explicitly restore terminal mode ahead of drop.
    pub fn restore(&mut self) {
        if self.active {
            let mut out = stdout();
            let _ = execute!(out, Show, LeaveAlternateScreen);
            let _ = out.flush();
            let _ = disable_raw_mode();
            self.active = false;
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Query current terminal dimensions (columns, rows), defaulting to (80, 24) on failure.
pub fn get_terminal_size() -> (u16, u16) {
    size().unwrap_or((80, 24))
}

/// Helper to get a flushed stdout handle.
pub fn get_stdout() -> Stdout {
    stdout()
}

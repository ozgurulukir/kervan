//! Interactive application loop and keyboard event dispatcher for the TUI navigator.

use crossterm::{
    cursor::MoveTo,
    event::{read, Event, KeyCode, KeyEventKind, KeyModifiers},
    queue,
    terminal::{Clear, ClearType},
};
use std::io::Write;

use super::data::NavigatorData;
use super::layout::{render_frame, ActivePane};
use super::terminal::get_terminal_size;

/// Terminal navigator application managing interactive focus, cursors, and rendering.
pub struct NavigatorApp {
    pub data: NavigatorData,
    pub active_pane: ActivePane,
    pub timeline_cursor: usize,
    pub tree_cursor: usize,
    pub inspector_scroll: usize,
}

impl NavigatorApp {
    /// Initialize a new navigator app.
    pub fn new(data: NavigatorData) -> Self {
        Self {
            data,
            active_pane: ActivePane::Timeline,
            timeline_cursor: 0,
            tree_cursor: 0,
            inspector_scroll: 0,
        }
    }

    /// Execute the interactive event loop until user requests exit.
    pub fn run<W: Write>(&mut self, out: &mut W) -> Result<(), String> {
        let _ = queue!(out, Clear(ClearType::All));
        let _ = out.flush();

        loop {
            let (cols, rows) = get_terminal_size();
            let (frame, tree_items, inspector_total) = render_frame(
                &mut self.data,
                self.active_pane,
                self.timeline_cursor,
                self.tree_cursor,
                self.inspector_scroll,
                cols,
                rows,
            );

            // Draw full frame at origin
            let _ = queue!(out, MoveTo(0, 0));
            for line in frame {
                let _ = write!(out, "{}\r\n", line);
            }
            let _ = out.flush();

            // Read keyboard event
            let event = read().map_err(|e| format!("Failed to read terminal event: {e}"))?;
            match event {
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }

                    // Check for exit
                    if key.code == KeyCode::Esc
                        || key.code == KeyCode::Char('q')
                        || key.code == KeyCode::Char('Q')
                        || (key.code == KeyCode::Char('c')
                            && key.modifiers.contains(KeyModifiers::CONTROL))
                    {
                        break;
                    }

                    match key.code {
                        KeyCode::Tab => {
                            self.active_pane = self.active_pane.next();
                        }
                        KeyCode::Left | KeyCode::Char('h') => {
                            self.data.step_backward();
                            self.inspector_scroll = 0;
                        }
                        KeyCode::Right | KeyCode::Char('l') => {
                            self.data.step_forward();
                            self.inspector_scroll = 0;
                        }
                        KeyCode::Char('r') | KeyCode::Char('R') => {
                            self.data.reset_to_head();
                            self.inspector_scroll = 0;
                        }
                        KeyCode::Char('w') | KeyCode::Char('W') => {
                            self.data.refresh_why();
                        }
                        KeyCode::Up | KeyCode::Char('k') => match self.active_pane {
                            ActivePane::Timeline => {
                                self.timeline_cursor = self.timeline_cursor.saturating_sub(1);
                            }
                            ActivePane::Tree => {
                                self.tree_cursor = self.tree_cursor.saturating_sub(1);
                            }
                            ActivePane::Inspector => {
                                self.inspector_scroll = self.inspector_scroll.saturating_sub(1);
                            }
                        },
                        KeyCode::Down | KeyCode::Char('j') => match self.active_pane {
                            ActivePane::Timeline => {
                                let max = self.data.timeline_records.len().saturating_sub(1);
                                if self.timeline_cursor < max {
                                    self.timeline_cursor += 1;
                                }
                            }
                            ActivePane::Tree => {
                                let max = tree_items.len().saturating_sub(1);
                                if self.tree_cursor < max {
                                    self.tree_cursor += 1;
                                }
                            }
                            ActivePane::Inspector => {
                                let max = inspector_total.saturating_sub(1);
                                if self.inspector_scroll < max {
                                    self.inspector_scroll += 1;
                                }
                            }
                        },
                        KeyCode::Enter => match self.active_pane {
                            ActivePane::Timeline => {
                                if let Some(rec) =
                                    self.data.timeline_records.get(self.timeline_cursor)
                                {
                                    self.data.set_active_seq(rec.seq);
                                    self.inspector_scroll = 0;
                                }
                            }
                            ActivePane::Tree => {
                                if let Some(item) = tree_items.get(self.tree_cursor) {
                                    if let Some(ref target) = item.target_urn {
                                        let _ = self.data.drill_into(target);
                                        self.timeline_cursor = 0;
                                        self.tree_cursor = 0;
                                        self.inspector_scroll = 0;
                                    }
                                }
                            }
                            ActivePane::Inspector => {}
                        },
                        KeyCode::Backspace if self.data.pop_history() => {
                            self.timeline_cursor = 0;
                            self.tree_cursor = 0;
                            self.inspector_scroll = 0;
                        }
                        _ => {}
                    }
                }
                Event::Resize(..) => {
                    let _ = queue!(out, Clear(ClearType::All));
                    let _ = out.flush();
                }
                _ => {}
            }
        }

        Ok(())
    }
}

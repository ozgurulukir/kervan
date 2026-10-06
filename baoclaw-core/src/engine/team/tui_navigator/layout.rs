//! Pure layout calculation and frame rendering for the 3-pane TUI navigator.

use super::causal_tree::{build_tree_items, render_causal_tree_slice, TreeItem};
use super::data::NavigatorData;
use super::inspector::render_entry_inspector;
use super::timeline::render_timeline_slice;

/// Represents which pane currently holds keyboard focus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ActivePane {
    Timeline,
    Tree,
    Inspector,
}

impl ActivePane {
    pub fn next(self) -> Self {
        match self {
            Self::Timeline => Self::Tree,
            Self::Tree => Self::Inspector,
            Self::Inspector => Self::Timeline,
        }
    }
}

/// Render a complete text frame of (cols x rows) dimensions.
pub fn render_frame(
    data: &mut NavigatorData,
    active_pane: ActivePane,
    timeline_cursor: usize,
    tree_cursor: usize,
    inspector_scroll: usize,
    cols: u16,
    rows: u16,
) -> (Vec<String>, Vec<TreeItem>, usize) {
    let width = cols as usize;
    let height = rows as usize;
    let mut frame = Vec::with_capacity(height);

    // 1. Header Banner
    let mode_str = if data.active_seq == data.head_seq {
        "LIVE"
    } else {
        "TIME-TRAVEL"
    };
    let header_text = format!(
        " BAOCLAW COCKPIT | Target: {} | Seq: {}/{} [{}]",
        data.target_urn, data.active_seq, data.head_seq, mode_str
    );
    frame.push(pad_or_truncate(&header_text, width));
    frame.push("═".repeat(width));

    // 2. Pane dimensions
    let content_height = height.saturating_sub(5).max(1);
    let w_left = (width * 30 / 100).max(18);
    let w_center = (width * 40 / 100).max(24);
    let w_right = width.saturating_sub(w_left + w_center + 2).max(16);

    // Pane title row
    let t_focus = if active_pane == ActivePane::Timeline {
        "►"
    } else {
        " "
    };
    let c_focus = if active_pane == ActivePane::Tree {
        "►"
    } else {
        " "
    };
    let i_focus = if active_pane == ActivePane::Inspector {
        "►"
    } else {
        " "
    };

    let p1_title = format!("{} 1. TIMELINE", t_focus);
    let p2_title = format!("{} 2. CAUSAL WHY", c_focus);
    let p3_title = format!("{} 3. INSPECTOR", i_focus);

    let title_line = format!(
        "{:<w_left$}│{:<w_center$}│{:<w_right$}",
        pad_or_truncate(&p1_title, w_left),
        pad_or_truncate(&p2_title, w_center),
        pad_or_truncate(&p3_title, w_right),
    );
    frame.push(pad_or_truncate(&title_line, width));

    // 3. Render content slices
    let t_lines = render_timeline_slice(
        &data.timeline_records,
        timeline_cursor,
        data.active_seq,
        w_left,
        content_height,
    );

    let (_, why) = data
        .current_state()
        .map(|(s, w)| (s.clone(), w.clone()))
        .unwrap_or_else(|_| {
            (
                Default::default(),
                crate::engine::catalog::history::WhyExplanation::fresh(&data.target_urn),
            )
        });

    let tree_items = build_tree_items(&why);
    let c_lines = render_causal_tree_slice(&tree_items, tree_cursor, w_center, content_height);

    let entry = data.current_entry();
    let i_lines = entry
        .as_ref()
        .map(|e| render_entry_inspector(e, w_right))
        .unwrap_or_else(|| vec!["  (No entry at active sequence)".to_string()]);
    let inspector_total_lines = i_lines.len();

    for row_idx in 0..content_height {
        let left_str = t_lines.get(row_idx).map(|s| s.as_str()).unwrap_or("");
        let center_str = c_lines.get(row_idx).map(|s| s.as_str()).unwrap_or("");
        let right_str = i_lines
            .get(row_idx + inspector_scroll)
            .map(|s| s.as_str())
            .unwrap_or("");

        let row_line = format!(
            "{:<w_left$}│{:<w_center$}│{:<w_right$}",
            pad_or_truncate(left_str, w_left),
            pad_or_truncate(center_str, w_center),
            pad_or_truncate(right_str, w_right),
        );
        frame.push(pad_or_truncate(&row_line, width));
    }

    // 4. Footer Help Bar
    frame.push("─".repeat(width));
    let help_line = if width >= 90 {
        " [←/→] Scrub Seq  [↑/↓] Move  [Tab] Pane  [Enter] Drill  [Bksp] Back  [w] Why  [r] Head  [q] Quit"
    } else {
        " [←/→] Scrub  [↑/↓] Move  [Tab] Pane  [Enter] Drill  [r] Head  [q] Quit"
    };
    frame.push(pad_or_truncate(help_line, width));

    (frame, tree_items, inspector_total_lines)
}

/// Truncate string to `max_len` unicode characters, adding ellipsis if truncated.
pub fn truncate_chars(s: &str, max_len: usize) -> String {
    let char_count = s.chars().count();
    if char_count > max_len {
        let keep = max_len.saturating_sub(3);
        let truncated: String = s.chars().take(keep).collect();
        let dots = ".".repeat(max_len.saturating_sub(truncated.chars().count()));
        format!("{}{}", truncated, dots)
    } else {
        s.to_string()
    }
}

/// Pad or truncate a string to fit exactly `max_len` unicode characters.
pub fn pad_or_truncate(s: &str, max_len: usize) -> String {
    let char_count = s.chars().count();
    if char_count > max_len {
        truncate_chars(s, max_len)
    } else {
        let pad = max_len.saturating_sub(char_count);
        format!("{}{}", s, " ".repeat(pad))
    }
}

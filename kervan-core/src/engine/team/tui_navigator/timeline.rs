//! Timeline event list and sequence formatting.

use crate::engine::catalog::history::HistoryRecord;

/// Format an event type badge.
pub fn event_badge(event_type: &str) -> &'static str {
    match event_type {
        "EntryRecorded" | "catalog.entry_created" => "[PROD]",
        "EntryInvalidated" | "catalog.entry_invalidated" => "[INVAL]",
        "EntryRevalidated" | "catalog.entry_revalidated" => "[REVAL]",
        "EntryRemoved" | "catalog.entry_removed" => "[DEL]",
        _ => "[EVENT]",
    }
}

/// Render a single line in the timeline.
pub fn format_timeline_row(
    record: &HistoryRecord,
    is_cursor: bool,
    is_active_seq: bool,
    max_width: usize,
) -> String {
    let cursor = if is_cursor { "►" } else { " " };
    let active_marker = if is_active_seq { "*" } else { " " };
    let badge = event_badge(&record.event_type);
    let time_sub = if record.recorded_at.len() >= 19 {
        &record.recorded_at[11..19] // HH:MM:SS
    } else {
        &record.recorded_at
    };

    let base = format!(
        "{}{} {:>4} {:<7} {:<8} {}",
        cursor, active_marker, record.seq, badge, time_sub, record.summary
    );

    super::layout::truncate_chars(&base, max_width)
}

/// Render the visible slice of the timeline based on scroll offset and available height.
pub fn render_timeline_slice(
    records: &[HistoryRecord],
    cursor: usize,
    active_seq: i64,
    width: usize,
    height: usize,
) -> Vec<String> {
    if records.is_empty() {
        return vec!["  (No events recorded)".to_string()];
    }

    let total = records.len();
    // Keep cursor within visible window
    let window_size = height.max(1);
    let start = if cursor >= window_size {
        cursor + 1 - window_size
    } else {
        0
    };
    let end = (start + window_size).min(total);

    let mut lines = Vec::with_capacity(end - start);
    for (i, rec) in records[start..end].iter().enumerate() {
        let idx = start + i;
        let is_cursor = idx == cursor;
        let is_active = rec.seq == active_seq;
        lines.push(format_timeline_row(rec, is_cursor, is_active, width));
    }

    lines
}

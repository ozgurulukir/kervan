//! Human-readable markdown formatters for common slash-command replies.
//!
//! Keeps web gateway responses aligned with the UI design language: no raw
//! emoji prefixes and no raw JSON code fences for routine command outcomes.

use crate::command_dispatch::render;
use serde_json::Value;

pub(crate) fn format_model_switch(value: &Value, fallback: &str) -> String {
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    match value
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(session_id) => format!("Switched model to `{model}` (session `{session_id}`)"),
        None => format!("Switched model to `{model}`"),
    }
}

pub(crate) fn format_home_switch(value: &Value) -> String {
    match value
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(session_id) => format!("Switched to Home HQ (session `{session_id}`)"),
        None => "Switched to Home HQ".to_owned(),
    }
}

pub(crate) fn format_compact(value: &Value) -> String {
    let (Some(before), Some(after), Some(saved)) = (
        value.get("tokens_before").and_then(Value::as_u64),
        value.get("tokens_after").and_then(Value::as_u64),
        value.get("tokens_saved").and_then(Value::as_u64),
    ) else {
        return render(value);
    };
    format!("Compacted: {before} \u{2192} {after} tokens (saved {saved})")
}

pub(crate) fn format_clear(value: &Value) -> String {
    let Some(removed) = value.get("messages_removed").and_then(Value::as_u64) else {
        return render(value);
    };
    let label = if removed == 1 { "message" } else { "messages" };
    format!("Session cleared ({removed} {label} removed).")
}

pub(crate) fn format_git_status(value: &Value) -> String {
    let Some(has_changes) = value.get("has_changes").and_then(Value::as_bool) else {
        return render(value);
    };
    let branch = value
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("detached HEAD");
    if !has_changes {
        return format!("Git `{branch}`: working tree clean.");
    }
    let staged = array_len(value, "staged_files");
    let modified = array_len(value, "modified_files");
    let untracked = array_len(value, "untracked_files");
    let mut parts = Vec::new();
    if staged > 0 {
        parts.push(format!("{staged} staged"));
    }
    if modified > 0 {
        parts.push(format!("{modified} modified"));
    }
    if untracked > 0 {
        parts.push(format!("{untracked} untracked"));
    }
    if parts.is_empty() {
        format!("Git `{branch}`: changes present.")
    } else {
        format!("Git `{branch}`: {}", parts.join(", "))
    }
}

pub(crate) fn format_git_diff(value: &Value) -> String {
    let Some(diff) = value.get("diff").and_then(Value::as_str) else {
        return render(value);
    };
    if diff.trim().is_empty() {
        return "No unstaged changes.".to_owned();
    }
    let body = diff.trim_end();
    let fence = "`".repeat(max_backtick_run(body).max(2) + 1);
    format!("{fence}diff\n{body}\n{fence}")
}

pub(crate) fn format_git_commit(value: &Value) -> String {
    let (Some(hash), Some(message)) = (
        value
            .get("hash")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty()),
        value.get("message").and_then(Value::as_str),
    ) else {
        return render(value);
    };
    let short_hash = hash.chars().take(8).collect::<String>();
    let subject = message.lines().next().unwrap_or(message);
    format!("Committed `{short_hash}`: {subject}")
}

pub(crate) fn format_export(value: &Value) -> String {
    let Some(path) = value
        .get("file_path")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return render(value);
    };
    let count = value.get("message_count").and_then(Value::as_u64);
    let size = value.get("size_bytes").and_then(Value::as_u64);
    match (count, size) {
        (Some(count), Some(size)) => {
            let label = if count == 1 { "message" } else { "messages" };
            format!("Exported {count} {label} ({size} bytes) to `{path}`")
        }
        (Some(count), None) => {
            let label = if count == 1 { "message" } else { "messages" };
            format!("Exported {count} {label} to `{path}`")
        }
        _ => format!("Exported session to `{path}`"),
    }
}

pub(crate) fn format_shutdown(value: &Value) -> String {
    if value.as_str() == Some("ok") {
        return "Daemon shutdown requested.".to_owned();
    }
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => "Daemon shutdown requested.".to_owned(),
        Some(false) => "Daemon shutdown refused.".to_owned(),
        None => render(value),
    }
}

fn max_backtick_run(text: &str) -> usize {
    let mut best = 0;
    let mut current = 0;
    for ch in text.chars() {
        if ch == '`' {
            current += 1;
            best = best.max(current);
        } else {
            current = 0;
        }
    }
    best
}

fn array_len(value: &Value, key: &str) -> usize {
    value.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

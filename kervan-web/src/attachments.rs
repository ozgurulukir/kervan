//! Whitelist sanitizer for browser-supplied attachments (#535).
//!
//! Ported from `gateways/web/src/attachments.ts`. Drops unknown keys, enforces
//! the allowed type/MIME pairs, validates the base64 charset and caps both
//! per-attachment and aggregate payload size.

use serde::Serialize;
use serde_json::Value;

pub const MAX_ATTACHMENTS: usize = 10;
/// Base64 character cap (~7.5 MB raw payload per attachment).
pub const MAX_ATTACHMENT_DATA_CHARS: usize = 10 * 1024 * 1024;
/// Aggregate base64 character cap (~15 MB decoded).
pub const MAX_TOTAL_ATTACHMENT_DATA_CHARS: usize = 2 * MAX_ATTACHMENT_DATA_CHARS;

const ALLOWED_DOCUMENT_MEDIA_TYPES: &[&str] = &[
    "application/pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/json",
];

/// The sanitized shape sent on to the daemon — only permitted keys survive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SanitizedAttachment {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub source: SanitizedSource,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SanitizedSource {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub media_type: String,
    pub data: String,
}

fn is_allowed_image_media_type(media_type: &str) -> bool {
    let Some(rest) = media_type.strip_prefix("image/") else {
        return false;
    };
    if media_type.starts_with("image/svg") || rest.is_empty() {
        return false;
    }
    rest.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-'))
}

/// `^[A-Za-z0-9+/_-]*={0,2}(?:\.\.\.)?$` with the legacy truncation marker.
fn is_base64(data: &str) -> bool {
    let bytes = data.as_bytes();
    let mut idx = 0;
    while idx < bytes.len()
        && (bytes[idx].is_ascii_alphanumeric() || matches!(bytes[idx], b'+' | b'/' | b'_' | b'-'))
    {
        idx += 1;
    }
    let mut padding = 0;
    while idx < bytes.len() && bytes[idx] == b'=' && padding < 2 {
        idx += 1;
        padding += 1;
    }
    if bytes.get(idx..) == Some(&b"..."[..]) {
        idx = bytes.len();
    }
    idx == bytes.len()
}

/// Returns `None` for empty/invalid input; otherwise the rebuilt attachments.
pub fn sanitize_attachments(raw: &Value) -> Option<Vec<SanitizedAttachment>> {
    let items = raw.as_array()?;
    if items.is_empty() {
        return None;
    }
    let mut sanitized = Vec::new();
    let mut total = 0usize;
    for item in items.iter().take(MAX_ATTACHMENTS) {
        let Some(item) = item.as_object() else {
            continue;
        };
        let attachment_kind: &'static str = match item.get("type").and_then(Value::as_str) {
            Some("image") => "image",
            Some("document") => "document",
            _ => continue,
        };
        let Some(source) = item.get("source").and_then(Value::as_object) else {
            continue;
        };
        if source.get("type").and_then(Value::as_str) != Some("base64") {
            continue;
        }
        let Some(media_type) = source.get("media_type").and_then(Value::as_str) else {
            continue;
        };
        let media_ok = if attachment_kind == "image" {
            is_allowed_image_media_type(media_type)
        } else {
            ALLOWED_DOCUMENT_MEDIA_TYPES.contains(&media_type)
        };
        if !media_ok {
            continue;
        }
        let Some(data) = source.get("data").and_then(Value::as_str) else {
            continue;
        };
        if data.is_empty()
            || data.len() > MAX_ATTACHMENT_DATA_CHARS
            || total + data.len() > MAX_TOTAL_ATTACHMENT_DATA_CHARS
            || !is_base64(data)
        {
            continue;
        }
        total += data.len();
        sanitized.push(SanitizedAttachment {
            kind: attachment_kind,
            source: SanitizedSource {
                kind: "base64",
                media_type: media_type.to_owned(),
                data: data.to_owned(),
            },
        });
    }
    (!sanitized.is_empty()).then_some(sanitized)
}

#[cfg(test)]
#[path = "attachments_tests.rs"]
mod tests;

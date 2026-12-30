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
/// UTF-8 byte cap for a `text` block before the truncation trailer (#1475).
/// Matches `DOCX_TEXT_CAP_BYTES` in `kervan-core/src/doc_upload.rs`.
pub const MAX_TEXT_ATTACHMENT_BYTES: usize = 400_000;

const ALLOWED_DOCUMENT_MEDIA_TYPES: &[&str] = &[
    "application/pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/json",
];

/// The sanitized shape sent on to the daemon — only permitted keys survive.
/// `base64` blocks carry `source`; `text` blocks carry the framed text directly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SanitizedAttachment {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<SanitizedSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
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

/// Sanitize one `image`/`document` base64 source into its wire shape.
fn sanitize_base64_source(
    attachment_kind: &str,
    source: &serde_json::Map<String, Value>,
    total: &mut usize,
) -> Option<SanitizedSource> {
    if source.get("type").and_then(Value::as_str) != Some("base64") {
        return None;
    }
    let media_type = source.get("media_type").and_then(Value::as_str)?;
    let media_ok = if attachment_kind == "image" {
        is_allowed_image_media_type(media_type)
    } else {
        ALLOWED_DOCUMENT_MEDIA_TYPES.contains(&media_type)
    };
    if !media_ok {
        return None;
    }
    let data = source.get("data").and_then(Value::as_str)?;
    if data.is_empty()
        || data.len() > MAX_ATTACHMENT_DATA_CHARS
        || total.saturating_add(data.len()) > MAX_TOTAL_ATTACHMENT_DATA_CHARS
        || !is_base64(data)
    {
        return None;
    }
    *total += data.len();
    Some(SanitizedSource {
        kind: "base64",
        media_type: media_type.to_owned(),
        data: data.to_owned(),
    })
}

/// Sanitize one `text` block, clamping UTF-8 bytes with a truncation trailer.
fn sanitize_text_block(raw_text: &str, total: &mut usize) -> Option<String> {
    if raw_text.is_empty() || raw_text.len() > MAX_ATTACHMENT_DATA_CHARS {
        return None;
    }
    let mut text = raw_text.to_owned();
    if text.len() > MAX_TEXT_ATTACHMENT_BYTES {
        kervan_core::text_util::truncate_utf8_bytes(&mut text, MAX_TEXT_ATTACHMENT_BYTES);
        text.push_str(&format!(
            "\n[document truncated at {MAX_TEXT_ATTACHMENT_BYTES} bytes]"
        ));
    }
    if total.saturating_add(text.len()) > MAX_TOTAL_ATTACHMENT_DATA_CHARS {
        return None;
    }
    *total += text.len();
    Some(text)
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
        match item.get("type").and_then(Value::as_str) {
            Some("image" | "document") => {
                let attachment_kind: &'static str = if item["type"] == "image" {
                    "image"
                } else {
                    "document"
                };
                let Some(source) = item.get("source").and_then(Value::as_object) else {
                    continue;
                };
                let Some(source) = sanitize_base64_source(attachment_kind, source, &mut total)
                else {
                    continue;
                };
                sanitized.push(SanitizedAttachment {
                    kind: attachment_kind,
                    source: Some(source),
                    text: None,
                });
            }
            Some("text") => {
                let Some(raw_text) = item.get("text").and_then(Value::as_str) else {
                    continue;
                };
                let Some(text) = sanitize_text_block(raw_text, &mut total) else {
                    continue;
                };
                sanitized.push(SanitizedAttachment {
                    kind: "text",
                    source: None,
                    text: Some(text),
                });
            }
            _ => continue,
        }
    }
    (!sanitized.is_empty()).then_some(sanitized)
}

#[cfg(test)]
#[path = "attachments_tests.rs"]
mod tests;

//! Native attachment picker read seam (#1240 Wave 6). The dialog itself is
//! opened Rust-side (`commands::pick_attachments` via
//! `tauri_plugin_dialog::DialogExt`); this module owns everything after the
//! user picks files: regular-file check, hard size cap, media-type derivation
//! by extension, and base64 payloads for the webview. Keeping the read here
//! (a Tauri-free seam) means no `fs` capability is ever granted — the
//! webview can only receive files it explicitly picked, already read.
//!
//! The 25 MiB hard cap is a desktop safety bound on the read itself; the UI
//! store still applies its own rules on top (10 MB document cap, type
//! classification), so web and desktop refusals read identically.

use std::path::Path;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
use tokio::io::AsyncReadExt;

/// Hard cap on one picked file. The metadata pre-check avoids reading an
/// obviously oversized file; the read itself is bounded to `cap + 1` bytes so
/// a writer growing the file between metadata and read is caught without
/// loading the whole file into memory.
pub const MAX_PICKED_BYTES: u64 = 25 * 1024 * 1024;

/// Which picker the webview asked for; drives the native dialog filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentKind {
    Image,
    Document,
}

impl AttachmentKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "image" => Ok(Self::Image),
            "document" => Ok(Self::Document),
            other => Err(format!(
                "Cannot open the attachment picker because the kind is unsupported: {other}. To fix, pass \"image\" or \"document\"."
            )),
        }
    }

    /// `(filter name, extensions)` for the native dialog.
    pub fn dialog_filter(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Image => ("Images", &["png", "jpg", "jpeg", "gif", "webp"]),
            Self::Document => (
                "Documents",
                &[
                    "pdf", "docx", "md", "markdown", "txt", "json", "csv", "log", "yaml", "yml",
                    "toml", "ini", "xml", "rs", "ts", "tsx", "js", "mjs", "cjs", "py", "sh", "sql",
                    "css",
                ],
            ),
        }
    }
}

/// One picked file as the webview receives it: bytes become a `File` there
/// and flow through the same classification/refusal path as web uploads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedAttachment {
    pub name: String,
    pub media_type: String,
    pub size: u64,
    pub base64: String,
}

/// Media type by (lowercased) extension, mirroring the web UI's accepted
/// image/document set. Unknown extensions yield `""` so the UI store refuses
/// the file through its normal type-refusal notice instead of a Rust error.
pub fn media_type_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "txt" | "log" | "yaml" | "yml" | "toml" | "ini" | "xml" | "rs" | "ts" | "tsx" | "js"
        | "mjs" | "cjs" | "py" | "sh" | "sql" | "css" => "text/plain",
        _ => "",
    }
}

/// Read one picked file with the hard cap applied. Async I/O throughout —
/// no lock is taken here at all.
pub async fn read_attachment_file(path: &Path) -> Result<PickedAttachment, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let metadata = tokio::fs::metadata(path).await.map_err(|e| {
        format!("Cannot attach {name} because it cannot be read: {e}. To fix, pick the file again.")
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "Cannot attach {name} because it is not a regular file. To fix, pick a regular file."
        ));
    }
    if metadata.len() > MAX_PICKED_BYTES {
        return Err(format!(
            "Cannot attach {name} because it exceeds the 25 MB desktop limit. To fix, pick a smaller file."
        ));
    }
    let file = tokio::fs::File::open(path).await.map_err(|e| {
        format!("Cannot attach {name} because it cannot be read: {e}. To fix, pick the file again.")
    })?;
    let bytes = read_capped(file, MAX_PICKED_BYTES).await.map_err(|e| {
        format!("Cannot attach {name} because it cannot be read: {e}. To fix, pick the file again.")
    })?;
    if bytes.len() as u64 > MAX_PICKED_BYTES {
        return Err(format!(
            "Cannot attach {name} because it exceeds the 25 MB desktop limit. To fix, pick a smaller file."
        ));
    }
    Ok(PickedAttachment {
        size: bytes.len() as u64,
        media_type: media_type_for(path).to_string(),
        base64: STANDARD.encode(bytes),
        name,
    })
}

/// Read at most `cap + 1` bytes: the extra byte signals an over-cap file
/// without ever buffering more than the cap plus one byte.
async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    reader: R,
    cap: u64,
) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .await?;
    Ok(bytes)
}

/// Read every picked path, in picker order; the first failure aborts the
/// batch (nothing is staged half-way through a picker round).
pub async fn read_picked_attachments(
    paths: &[std::path::PathBuf],
) -> Result<Vec<PickedAttachment>, String> {
    let mut picked = Vec::with_capacity(paths.len());
    for path in paths {
        picked.push(read_attachment_file(path).await?);
    }
    Ok(picked)
}

#[cfg(test)]
#[path = "attachment_tests.rs"]
mod tests;

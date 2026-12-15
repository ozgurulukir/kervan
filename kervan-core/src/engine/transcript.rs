use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, SeekFrom};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// A single transcript record.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TranscriptEntry {
    pub timestamp: String,
    pub entry_type: TranscriptEntryType,
    pub data: Value,
}

/// The type of a transcript entry.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum TranscriptEntryType {
    UserMessage,
    AssistantMessage,
    ToolUse,
    ToolResult,
    SystemEvent,
}

/// Session transcript writer — appends entries to a JSONL file asynchronously.
pub struct TranscriptWriter {
    path: PathBuf,
    session_id: String,
}

impl TranscriptWriter {
    /// Create or open a transcript file for the given session asynchronously.
    ///
    /// The file is stored at `~/.kervan/sessions/{session_id}.jsonl`.
    pub async fn open(session_id: &str) -> Result<Self, std::io::Error> {
        let dir = Self::sessions_dir()?;
        Self::open_in_dir(session_id, &dir).await
    }

    /// Create or open a transcript file in a specific directory asynchronously.
    pub async fn open_in_dir(session_id: &str, dir: &Path) -> Result<Self, std::io::Error> {
        let path =
            crate::engine::session_persistence::session_artifact_path(dir, session_id, "jsonl")?;
        tokio::fs::create_dir_all(dir).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).await?;
        }
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
        }
        drop(file);
        // A previous run may have died mid-append, leaving a newline-less
        // partial line; repair it before appending so records never glue
        // together (#424).
        Self::truncate_torn_tail(&path).await?;
        Ok(Self {
            path,
            session_id: session_id.to_string(),
        })
    }

    /// Truncate a torn tail back to the last newline (#424).
    ///
    /// A short write (ENOSPC, signal) can leave a newline-less partial JSON
    /// line at the end of the file; the next append would glue onto it, so
    /// one invalid line swallows the truncated entry *and* the following one
    /// (the loader drops unparsable lines). On open, truncate back to the
    /// last newline — or to the start of the file when it contains none —
    /// so appends always begin on a line boundary.
    ///
    /// Runs on its own non-append handle: Windows denies `set_len` on an
    /// append-mode handle (FILE_APPEND_DATA lacks FILE_WRITE_DATA), so the
    /// truncation cannot ride the writer's own file.
    async fn truncate_torn_tail(path: &Path) -> Result<(), std::io::Error> {
        let mut file = tokio::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .await?;
        // Backwards scan window; a single JSONL line can exceed one window,
        // so keep widening until a newline is found or the file starts.
        const TAIL_SCAN_CHUNK: u64 = 64 * 1024;
        let original_len = file.metadata().await?.len();
        if original_len == 0 {
            return Ok(());
        }
        let mut end = original_len;
        loop {
            let start = end.saturating_sub(TAIL_SCAN_CHUNK);
            let mut buf = vec![0u8; (end - start) as usize];
            file.seek(SeekFrom::Start(start)).await?;
            file.read_exact(&mut buf).await?;
            if let Some(pos) = buf.iter().rposition(|&b| b == b'\n') {
                let keep = start + pos as u64 + 1;
                // Re-stat immediately before truncating: a concurrent append
                // past the scanned window must not be cut off (#563).
                if keep < original_len {
                    if let Ok(meta) = file.metadata().await {
                        if meta.len() == original_len {
                            file.set_len(keep).await?;
                        }
                    }
                }
                return Ok(());
            }
            end = start;
            if end == 0 {
                // No newline anywhere: the whole file is one torn tail.
                if let Ok(meta) = file.metadata().await {
                    if meta.len() == original_len {
                        file.set_len(0).await?;
                    }
                }
                return Ok(());
            }
        }
    }

    /// Set the file length on a dedicated non-append handle (Windows denies
    /// `set_len` on append-mode handles — see [`Self::truncate_torn_tail`]).
    async fn truncate_len(path: &Path, len: u64) -> Result<(), std::io::Error> {
        let file = tokio::fs::OpenOptions::new().write(true).open(path).await?;
        file.set_len(len).await
    }

    /// Roll back a failed append only while the file still has exactly the
    /// length our payload would have produced. A different length means either
    /// a short write or a concurrent append; truncating then would destroy the
    /// other writer's bytes, so defer to the next open's torn-tail repair (#563).
    async fn rollback_append_if_owned(path: &Path, pre_write_len: u64, payload_len: u64) {
        let expected = pre_write_len + payload_len;
        let current = match tokio::fs::metadata(path).await {
            Ok(meta) => meta.len(),
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[transcript] WARNING: could not stat transcript for rollback: {e}; deferring to torn-tail repair"
                );
                return;
            }
        };
        if current != expected {
            crate::log_lifecycle!(
                warn,
                "[transcript] WARNING: skipped rollback — file length {current} != expected {expected}; deferring to torn-tail repair"
            );
            return;
        }
        if let Err(e) = Self::truncate_len(path, pre_write_len).await {
            crate::log_lifecycle!(
                warn,
                "[transcript] WARNING: could not roll back torn append: {e}"
            );
        }
    }

    /// Append a single entry as a JSON line + flush asynchronously.
    ///
    /// On a write error the file is rolled back to its pre-write length only
    /// when no other writer has appended since; otherwise the tail is left
    /// for the next open's torn-tail repair (#424, #563).
    pub async fn append(&mut self, entry: &TranscriptEntry) -> Result<(), std::io::Error> {
        let line = serde_json::to_string(entry)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let payload = format!("{}\n", line);
        // Reopen per append so an atomic rewrite (compaction persistence, #1171)
        // is observed by the next entry instead of writing to an unlinked inode.
        // Re-validate the path and mode on every reopen: a rewrite or local
        // tamper must not turn the append handle into a symlink target or a
        // group-readable file.
        let dir = self.path.parent().unwrap_or_else(|| Path::new(""));
        let path = crate::engine::session_persistence::session_artifact_path(
            dir,
            &self.session_id,
            "jsonl",
        )?;
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
        }
        let mut file = file;
        let pre_write_len = file.metadata().await?.len();
        if let Err(e) = file.write_all(payload.as_bytes()).await {
            Self::rollback_append_if_owned(&path, pre_write_len, payload.len() as u64).await;
            return Err(e);
        }
        file.flush().await
    }

    /// Load all valid transcript entries for a session (synchronous).
    ///
    /// Corrupted JSON lines are silently skipped.
    pub fn load(session_id: &str) -> Result<Vec<TranscriptEntry>, std::io::Error> {
        let dir = Self::sessions_dir()?;
        Self::load_from_dir(session_id, &dir)
    }

    /// Load all valid transcript entries from a specific directory (synchronous).
    pub fn load_from_dir(
        session_id: &str,
        dir: &Path,
    ) -> Result<Vec<TranscriptEntry>, std::io::Error> {
        let path =
            crate::engine::session_persistence::session_artifact_path(dir, session_id, "jsonl")?;
        let file = std::fs::File::open(&path)?;
        let reader = std::io::BufReader::new(file);
        let mut entries = Vec::new();
        // Read failures (I/O, invalid UTF-8) must not be dropped: the caller
        // would resume on a lossy transcript with no signal (#563).
        let mut read_errors: Vec<(u64, std::io::Error)> = Vec::new();
        let mut offset: u64 = 0;
        for line_result in reader.lines() {
            match line_result {
                Ok(line) => {
                    offset += line.len() as u64 + 1; // + newline delimiter
                    if line.trim().is_empty() {
                        continue;
                    }
                    if let Ok(entry) = serde_json::from_str::<TranscriptEntry>(&line) {
                        entries.push(entry);
                    }
                }
                Err(e) => read_errors.push((offset, e)),
            }
        }
        if !read_errors.is_empty() {
            let count = read_errors.len();
            let (byte_offset, error) = &read_errors[0];
            return Err(std::io::Error::new(
                error.kind(),
                format!(
                    "transcript read failed at byte offset {byte_offset} ({count} unreadable line(s)): {error}"
                ),
            ));
        }
        Ok(entries)
    }

    /// Asynchronously load all valid transcript entries for a session.
    pub async fn load_async(session_id: &str) -> Result<Vec<TranscriptEntry>, std::io::Error> {
        let dir = Self::sessions_dir()?;
        Self::load_from_dir_async(session_id, &dir).await
    }

    /// Asynchronously load all valid transcript entries from a specific directory.
    pub async fn load_from_dir_async(
        session_id: &str,
        dir: &Path,
    ) -> Result<Vec<TranscriptEntry>, std::io::Error> {
        let session_id = session_id.to_string();
        let dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || Self::load_from_dir(&session_id, &dir))
            .await
            .map_err(std::io::Error::other)?
    }

    /// Get the session ID.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Return the sessions directory path (`$KERVAN_HOME/sessions`, else
    /// `<user home>/.kervan/sessions`); one home rule, shared with
    /// persistence. `NotFound` when no state root resolves: the caller then
    /// writes no transcript instead of one under `/tmp` or `./.kervan` (#669).
    fn sessions_dir() -> Result<PathBuf, std::io::Error> {
        crate::engine::session_persistence::default_sessions_dir().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no state root (KERVAN_HOME / HOME) for sessions",
            )
        })
    }
}

/// Rebuild a messages vector from transcript entries.
///
/// Only UserMessage and AssistantMessage entries are converted back to Messages.
/// ToolUse and ToolResult entries are skipped since they are embedded in the
/// assistant/user messages.
pub fn rebuild_messages_from_transcript(
    entries: &[TranscriptEntry],
) -> Vec<crate::models::message::Message> {
    use crate::models::message::{ApiUserMessage, Message, MessageContent};

    let mut messages: Vec<Message> = Vec::new();
    let mut pending_tool_results: Vec<serde_json::Value> = Vec::new();

    for entry in entries {
        match entry.entry_type {
            TranscriptEntryType::UserMessage | TranscriptEntryType::AssistantMessage => {
                // Flush any pending tool results as a user message first
                if !pending_tool_results.is_empty() {
                    messages.push(Message {
                        uuid: uuid::Uuid::new_v4().to_string(),
                        timestamp: entry.timestamp.clone(),
                        content: MessageContent::User {
                            message: ApiUserMessage {
                                role: "user".to_string(),
                                content: serde_json::Value::Array(std::mem::take(
                                    &mut pending_tool_results,
                                )),
                            },
                            is_meta: false,
                            tool_use_result: None,
                        },
                    });
                }
                // Add the actual message
                if let Ok(msg) = serde_json::from_value::<Message>(entry.data.clone()) {
                    messages.push(msg);
                }
            }
            TranscriptEntryType::ToolResult => {
                // Accumulate tool results to be flushed as a user message
                let tool_use_id = entry
                    .data
                    .get("tool_use_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let raw_output = entry
                    .data
                    .get("output")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                // API requires content to be a string or array of content blocks, not an object
                let output_str = match &raw_output {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Null => String::new(),
                    other => serde_json::to_string(other).unwrap_or_default(),
                };
                let is_error = entry
                    .data
                    .get("is_error")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                pending_tool_results.push(serde_json::json!({
                    "type": "tool_result",
                    "tool_use_id": tool_use_id,
                    "content": output_str,
                    "is_error": is_error,
                }));
            }
            TranscriptEntryType::SystemEvent => {
                if let Some(msg) =
                    crate::engine::transcript_persist::message_from_system_event(entry)
                {
                    messages.push(msg);
                }
            }
            TranscriptEntryType::ToolUse => {}
        }
    }

    // Flush any remaining tool results
    if !pending_tool_results.is_empty() {
        messages.push(Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: serde_json::Value::Array(pending_tool_results),
                },
                is_meta: false,
                tool_use_result: None,
            },
        });
    }

    messages
}

/// Snap a tail-cut index back to a complete user-turn boundary.
///
/// A turn's transcript entries always open with a `UserMessage` (the user's
/// prompt) followed by its `AssistantMessage` and `ToolResult` entries, so a
/// tail slice starting at a `UserMessage` can never orphan a `tool_result`
/// from its `tool_use`. Returns the nearest `UserMessage` index at or before
/// `cut`; when the prefix has no user message at all (pathological —
/// transcripts open with one), the tail is dropped entirely by returning
/// `entries.len()`.
pub fn align_cut_to_user_turn(entries: &[TranscriptEntry], cut: usize) -> usize {
    let mut c = cut.min(entries.len());
    if c >= entries.len() {
        return entries.len();
    }
    while c > 0 {
        if entries[c].entry_type == TranscriptEntryType::UserMessage {
            return c;
        }
        c -= 1;
    }
    // c == 0: only aligned if the very first entry opens a turn.
    if !entries.is_empty() && entries[0].entry_type == TranscriptEntryType::UserMessage {
        0
    } else {
        entries.len()
    }
}

/// Rebuild messages from transcript entries, limited to the last `max_entries`.
///
/// If the entry count exceeds `max_entries`, only the tail is rebuilt, with
/// the cut aligned to a complete user turn (see [`align_cut_to_user_turn`]).
/// When a `summary` is provided and truncation occurs, a `CompactBoundary`
/// system message is prepended so the LLM has context about earlier turns.
pub fn rebuild_messages_from_transcript_limited(
    entries: &[TranscriptEntry],
    max_entries: usize,
    summary: Option<&str>,
) -> Vec<crate::models::message::Message> {
    use crate::models::message::{Message, MessageContent, SystemSubtype};

    if entries.len() <= max_entries {
        return rebuild_messages_from_transcript(entries);
    }

    if max_entries == 0 {
        return Vec::new();
    }

    let start = align_cut_to_user_turn(entries, entries.len() - max_entries);
    let limited = &entries[start..];
    let mut messages = rebuild_messages_from_transcript(limited);

    if let Some(summary_text) = summary {
        if !summary_text.is_empty() {
            let boundary = Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::System {
                    subtype: SystemSubtype::CompactBoundary,
                    content: format!("[Session Memory — earlier context]\n{}", summary_text),
                },
            };
            messages.insert(0, boundary);
        }
    }

    messages
}

/// Find the transcript session a caller should resume.
///
/// Sessions are stored as `{cwd_hash}-{surface}.jsonl`.  Resolution order,
/// scoped to the caller's own surface-suffixed `preferred_session_id` id:
/// that exact id if its transcript exists, else the newest
/// transcript carrying the **same surface** suffix.  A preferred id with
/// no surface part (e.g. `cron-{uuid}`) never adopts a transcript.
///
/// Surface isolation is deliberate: without it the newest transcript for
/// the cwd wins regardless of which surface wrote it, and the resuming
/// session inherits another surface's history and memory summary.
pub fn find_latest_session_for_cwd(cwd: &str, preferred_session_id: &str) -> Option<String> {
    let sessions_dir = crate::brand::home_opt()?.join("sessions");
    find_latest_session_for_cwd_in(&sessions_dir, cwd, preferred_session_id)
}

/// Directory-injectable variant of [`find_latest_session_for_cwd`] (test seam).
pub fn find_latest_session_for_cwd_in(
    sessions_dir: &std::path::Path,
    cwd: &str,
    preferred_session_id: &str,
) -> Option<String> {
    if !sessions_dir.is_dir() {
        return None;
    }

    // Match the current 16-character cwd identity and the legacy 8-character
    // FNV identity so existing transcripts remain discoverable during migration.
    let cwd_hash = cwd_identity_hash(cwd);
    let prefixes = [cwd_hash.as_str(), &cwd_hash[..8]];

    let mut candidates: Vec<(String, std::time::SystemTime)> = Vec::new();

    if let Ok(entries) = std::fs::read_dir(sessions_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if prefixes.iter().any(|prefix| name.starts_with(prefix)) && name.ends_with(".jsonl") {
                let session_id = name.trim_end_matches(".jsonl").to_string();
                if let Ok(meta) = entry.metadata() {
                    if let Ok(modified) = meta.modified() {
                        candidates.push((session_id, modified));
                    }
                }
            }
        }
    }

    if candidates.iter().any(|(id, _)| id == preferred_session_id) {
        return Some(preferred_session_id.to_string());
    }
    let surface = session_surface(preferred_session_id, &cwd_hash);
    match surface {
        Some(surface) => candidates
            .into_iter()
            .filter(|(id, _)| session_surface(id, &cwd_hash) == Some(surface))
            .max_by_key(|(_, modified)| *modified)
            .map(|(id, _)| id),
        // The preferred id has no surface suffix (e.g. ephemeral job
        // sessions) — never adopt another session's transcript.
        None => None,
    }
}

/// The surface component of a session id: the part after the cwd hash
/// and its separator dash (e.g. `db7ff752…-telegram` → `telegram`).
pub fn session_surface<'a>(session_id: &'a str, cwd_hash: &str) -> Option<&'a str> {
    session_id
        .strip_prefix(cwd_hash)
        .or_else(|| session_id.strip_prefix(&cwd_hash[..8]))
        .and_then(|rest| rest.strip_prefix('-'))
        .filter(|surface| !surface.is_empty())
}

/// 16-character FNV-1a identity hash for a cwd.
///
/// Single source of truth: session ids are built from this (main.rs
/// `cwd_hash` delegates here), so resume's surface matching always agrees
/// with id construction.
pub fn cwd_identity_hash(cwd: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in cwd.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", h)
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;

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
    file: tokio::fs::File,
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
            .read(true)
            .write(true)
            .create(true)
            .append(true)
            .open(&path)
            .await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
        }
        // A previous run may have died mid-append, leaving a newline-less
        // partial line; repair it before appending so records never glue
        // together (#424).
        Self::truncate_torn_tail(&path).await?;
        Ok(Self {
            file,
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
                eprintln!(
                    "[transcript] WARNING: could not stat transcript for rollback: {e}; deferring to torn-tail repair"
                );
                return;
            }
        };
        if current != expected {
            eprintln!(
                "[transcript] WARNING: skipped rollback — file length {current} != expected {expected}; deferring to torn-tail repair"
            );
            return;
        }
        if let Err(e) = Self::truncate_len(path, pre_write_len).await {
            eprintln!("[transcript] WARNING: could not roll back torn append: {e}");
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
        let pre_write_len = self.file.metadata().await?.len();
        if let Err(e) = self.file.write_all(payload.as_bytes()).await {
            Self::rollback_append_if_owned(&self.path, pre_write_len, payload.len() as u64).await;
            return Err(e);
        }
        self.file.flush().await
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
            _ => {} // Skip ToolUse, SystemEvent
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
mod tests {
    use super::*;
    use serde_json::json;

    /// Temp dir whose handed-out root is canonicalized so macOS `/var -> private/var`
    /// ancestors don't trip the symlink-prefix guard. In-tree symlinks stay untouched.
    struct CanonTestDir {
        _inner: tempfile::TempDir,
        root: std::path::PathBuf,
    }

    impl CanonTestDir {
        fn new() -> Self {
            let inner = tempfile::tempdir().unwrap();
            let root = inner.path().canonicalize().unwrap();
            Self {
                _inner: inner,
                root,
            }
        }

        fn path(&self) -> &std::path::Path {
            &self.root
        }
    }

    /// Create an empty transcript file with a deterministic mtime so
    /// "newest" comparisons are stable.
    fn write_session_file(
        dir: &std::path::Path,
        session_id: &str,
        modified: std::time::SystemTime,
    ) {
        let path = dir.join(format!("{}.jsonl", session_id));
        std::fs::write(&path, "").unwrap();
        let f = std::fs::File::options().write(true).open(&path).unwrap();
        f.set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
    }

    fn unix_time(secs: u64) -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs)
    }

    #[test]
    fn test_resume_prefers_exact_session_id() {
        let dir = CanonTestDir::new();
        let hash = cwd_identity_hash("/proj");
        write_session_file(dir.path(), &format!("{}-telegram", hash), unix_time(2000));
        write_session_file(dir.path(), &format!("{}-default", hash), unix_time(1000));

        let found =
            find_latest_session_for_cwd_in(dir.path(), "/proj", &format!("{}-default", hash))
                .unwrap();
        assert_eq!(found, format!("{}-default", hash));
    }

    #[test]
    fn test_resume_never_adopts_other_surface() {
        let dir = CanonTestDir::new();
        let hash = cwd_identity_hash("/proj");
        write_session_file(dir.path(), &format!("{}-telegram", hash), unix_time(2000));
        write_session_file(dir.path(), &format!("{}-default", hash), unix_time(1000));

        // The preferred surface (`-web`) has no transcript at all: the
        // newer cross-surface file must not be adopted.
        let found = find_latest_session_for_cwd_in(dir.path(), "/proj", &format!("{}-web", hash));
        assert_eq!(found, None);
    }

    #[test]
    fn test_resume_prefers_older_same_surface_over_newer_cross_surface() {
        let dir = CanonTestDir::new();
        let hash = cwd_identity_hash("/proj");
        write_session_file(dir.path(), &format!("{}-telegram", hash), unix_time(2000));
        write_session_file(dir.path(), &format!("{}-default", hash), unix_time(1000));
        write_session_file(dir.path(), &format!("{}-web", hash), unix_time(500));

        // `-web` has no exact match, but its own older transcript exists —
        // the same-surface fallback must return it, not the newer telegram.
        let found =
            find_latest_session_for_cwd_in(dir.path(), "/proj", &format!("{}-web", hash)).unwrap();
        assert_eq!(found, format!("{}-web", hash));
    }

    #[test]
    fn test_resume_matches_legacy_hash_same_surface() {
        let dir = CanonTestDir::new();
        let hash = cwd_identity_hash("/proj");
        write_session_file(
            dir.path(),
            &format!("{}-default", &hash[..8]),
            unix_time(1000),
        );

        let found =
            find_latest_session_for_cwd_in(dir.path(), "/proj", &format!("{}-default", hash))
                .unwrap();
        assert_eq!(found, format!("{}-default", &hash[..8]));
    }

    #[test]
    fn test_resume_surfaceless_preferred_never_adopts() {
        let dir = CanonTestDir::new();
        let hash = cwd_identity_hash("/proj");
        write_session_file(dir.path(), &format!("{}-telegram", hash), unix_time(2000));

        // Ephemeral job sessions have no surface — never resume another's.
        let found = find_latest_session_for_cwd_in(dir.path(), "/proj", "cron-ab12cd34");
        assert_eq!(found, None);
    }

    #[test]
    fn test_session_surface_extraction() {
        let hash = cwd_identity_hash("/proj");
        assert_eq!(
            session_surface(&format!("{}-telegram", hash), &hash),
            Some("telegram")
        );
        assert_eq!(
            session_surface(&format!("{}-default", &hash[..8]), &hash),
            Some("default")
        );
        assert_eq!(session_surface(&hash, &hash), None);
        assert_eq!(session_surface("cron-ab12cd34", &hash), None);
        assert_eq!(session_surface(&format!("{}-", hash), &hash), None);
    }

    /// Helper to create a test TranscriptEntry.
    fn make_entry(entry_type: TranscriptEntryType, data: Value) -> TranscriptEntry {
        TranscriptEntry {
            timestamp: chrono::Utc::now().to_rfc3339(),
            entry_type,
            data,
        }
    }

    #[test]
    fn test_transcript_entry_serialization_roundtrip() {
        let entry = make_entry(
            TranscriptEntryType::UserMessage,
            json!({"role": "user", "content": "hello"}),
        );
        let json_str = serde_json::to_string(&entry).unwrap();
        let deserialized: TranscriptEntry = serde_json::from_str(&json_str).unwrap();
        assert_eq!(entry, deserialized);
    }

    #[test]
    fn test_transcript_entry_type_variants() {
        let types = vec![
            TranscriptEntryType::UserMessage,
            TranscriptEntryType::AssistantMessage,
            TranscriptEntryType::ToolUse,
            TranscriptEntryType::ToolResult,
            TranscriptEntryType::SystemEvent,
        ];
        for t in types {
            let entry = make_entry(t.clone(), json!({}));
            let json_str = serde_json::to_string(&entry).unwrap();
            let deserialized: TranscriptEntry = serde_json::from_str(&json_str).unwrap();
            assert_eq!(entry.entry_type, deserialized.entry_type);
        }
    }

    #[tokio::test]
    async fn test_write_and_load_roundtrip() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");

        let session_id = "test-roundtrip-session";
        let entries = vec![
            make_entry(
                TranscriptEntryType::UserMessage,
                json!({"content": "hello"}),
            ),
            make_entry(
                TranscriptEntryType::AssistantMessage,
                json!({"content": "hi there"}),
            ),
            make_entry(
                TranscriptEntryType::ToolUse,
                json!({"tool": "bash", "input": {"cmd": "ls"}}),
            ),
            make_entry(
                TranscriptEntryType::ToolResult,
                json!({"output": "file.txt"}),
            ),
        ];

        // Write entries
        {
            let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
                .await
                .unwrap();
            assert_eq!(writer.session_id(), session_id);
            for entry in &entries {
                writer.append(entry).await.unwrap();
            }
        }

        // Load and verify
        let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
        assert_eq!(loaded.len(), entries.len());
        for (original, loaded_entry) in entries.iter().zip(loaded.iter()) {
            assert_eq!(original.entry_type, loaded_entry.entry_type);
            assert_eq!(original.data, loaded_entry.data);
            assert_eq!(original.timestamp, loaded_entry.timestamp);
        }

        // Load async and verify
        let loaded_async = TranscriptWriter::load_from_dir_async(session_id, &sessions_dir)
            .await
            .unwrap();
        assert_eq!(loaded_async.len(), entries.len());
    }

    #[tokio::test]
    async fn test_corrupted_lines_skipped() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");

        let session_id = "test-corrupted-session";

        // Write a valid entry
        {
            let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
                .await
                .unwrap();
            let entry = make_entry(
                TranscriptEntryType::UserMessage,
                json!({"content": "valid"}),
            );
            writer.append(&entry).await.unwrap();
        }

        // Manually append a corrupted line
        let path = sessions_dir.join(format!("{}.jsonl", session_id));
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(file, "{{this is not valid json}}").unwrap();
        writeln!(file).unwrap(); // empty line

        // Write another valid entry
        {
            let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
                .await
                .unwrap();
            let entry = make_entry(
                TranscriptEntryType::AssistantMessage,
                json!({"content": "also valid"}),
            );
            writer.append(&entry).await.unwrap();
        }

        // Load should skip corrupted and empty lines
        let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].entry_type, TranscriptEntryType::UserMessage);
        assert_eq!(loaded[1].entry_type, TranscriptEntryType::AssistantMessage);
    }

    #[tokio::test]
    async fn test_torn_tail_repaired_on_reopen_and_not_glued() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");
        let session_id = "test-torn-tail-session";

        let first = make_entry(TranscriptEntryType::UserMessage, json!({"content": "one"}));
        let second = make_entry(
            TranscriptEntryType::AssistantMessage,
            json!({"content": "two"}),
        );
        {
            let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
                .await
                .unwrap();
            writer.append(&first).await.unwrap();
            writer.append(&second).await.unwrap();
        }

        // Simulate a short write: a partial JSON line with no trailing
        // newline (a crash/ENOSPC mid-append).
        let path = sessions_dir.join(format!("{}.jsonl", session_id));
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            write!(file, "{{\"torn\"").unwrap();
        }

        // Reopening repairs the torn tail before the next append.
        let third = make_entry(TranscriptEntryType::ToolResult, json!({"output": "three"}));
        {
            let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
                .await
                .unwrap();
            writer.append(&third).await.unwrap();
        }

        // The torn bytes are gone and the new record starts on a fresh line.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            !raw.contains("\"torn\""),
            "torn tail must be truncated on open, got: {raw}"
        );
        assert!(raw.ends_with('\n'));

        // Both old records survived and the post-repair record parses too —
        // nothing was glued into an unparsable line.
        let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].entry_type, TranscriptEntryType::UserMessage);
        assert_eq!(loaded[1].entry_type, TranscriptEntryType::AssistantMessage);
        assert_eq!(loaded[2].entry_type, TranscriptEntryType::ToolResult);
        assert_eq!(loaded[2].data, json!({"output": "three"}));
    }

    #[tokio::test]
    async fn test_fully_torn_file_is_reset_on_open() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");
        let session_id = "test-all-torn-session";

        let path = sessions_dir.join(format!("{}.jsonl", session_id));
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(&path, "{\"no newline at all\"").unwrap();

        let entry = make_entry(TranscriptEntryType::UserMessage, json!({"content": "hi"}));
        let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
            .await
            .unwrap();
        writer.append(&entry).await.unwrap();

        // The whole file was a torn tail: truncated to zero, then the new
        // record is the only content.
        let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].data, json!({"content": "hi"}));
    }

    #[test]
    fn test_load_nonexistent_session_returns_error() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();

        let result = TranscriptWriter::load_from_dir("nonexistent-session-id", &sessions_dir);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_empty_file_loads_empty_vec() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");

        let session_id = "test-empty-session";

        // Create an empty file by opening and immediately closing
        {
            let _writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
                .await
                .unwrap();
        }

        let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
        assert!(loaded.is_empty());
    }

    #[test]
    fn test_rebuild_messages_from_transcript() {
        use crate::models::message::{
            ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent,
        };

        let user_msg = Message {
            uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String("hello".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        };

        let assistant_msg = Message {
            uuid: "550e8400-e29b-41d4-a716-446655440001".to_string(),
            timestamp: "2024-01-15T10:30:01Z".to_string(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::Text {
                        text: "hi".to_string(),
                    }],
                    stop_reason: Some("end_turn".to_string()),
                    usage: None,
                },
                cost_usd: 0.001,
                duration_ms: 100,
            },
        };

        let entries = vec![
            TranscriptEntry {
                timestamp: "2024-01-15T10:30:00Z".to_string(),
                entry_type: TranscriptEntryType::UserMessage,
                data: serde_json::to_value(&user_msg).unwrap(),
            },
            TranscriptEntry {
                timestamp: "2024-01-15T10:30:01Z".to_string(),
                entry_type: TranscriptEntryType::AssistantMessage,
                data: serde_json::to_value(&assistant_msg).unwrap(),
            },
            TranscriptEntry {
                timestamp: "2024-01-15T10:30:02Z".to_string(),
                entry_type: TranscriptEntryType::ToolUse,
                data: json!({"tool_name": "bash", "input": {}}),
            },
            TranscriptEntry {
                timestamp: "2024-01-15T10:30:03Z".to_string(),
                entry_type: TranscriptEntryType::ToolResult,
                data: json!({"output": "ok"}),
            },
        ];

        let messages = rebuild_messages_from_transcript(&entries);
        // UserMessage, AssistantMessage, and a ToolResult user message
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].uuid, user_msg.uuid);
        assert_eq!(messages[1].uuid, assistant_msg.uuid);
        // Third message should be a user message with tool results
        if let MessageContent::User { message: msg, .. } = &messages[2].content {
            assert_eq!(msg.role, "user");
        } else {
            panic!("Expected User message with tool results");
        }
    }

    #[test]
    fn test_align_cut_snaps_back_to_user_turn() {
        use TranscriptEntryType as T;
        let entries = vec![
            make_entry(T::UserMessage, json!({})),
            make_entry(T::AssistantMessage, json!({})),
            make_entry(T::ToolUse, json!({})),
            make_entry(T::ToolResult, json!({})),
            make_entry(T::UserMessage, json!({})),
            make_entry(T::AssistantMessage, json!({})),
        ];
        // Cut lands on the second turn's start → unchanged.
        assert_eq!(align_cut_to_user_turn(&entries, 4), 4);
        // Cut lands mid-turn (AssistantMessage) → snaps back to turn start.
        assert_eq!(align_cut_to_user_turn(&entries, 5), 4);
        // Cut lands on a ToolResult → snaps back past the whole first turn.
        assert_eq!(align_cut_to_user_turn(&entries, 3), 0);
        assert_eq!(align_cut_to_user_turn(&entries, 0), 0);
    }

    #[test]
    fn test_align_cut_without_user_message_drops_tail() {
        use TranscriptEntryType as T;
        let entries = vec![
            make_entry(T::AssistantMessage, json!({})),
            make_entry(T::ToolResult, json!({})),
        ];
        // No UserMessage anywhere → the tail would be pair-less; drop it.
        assert_eq!(align_cut_to_user_turn(&entries, 1), 2);
    }

    #[test]
    fn test_rebuild_limited_starts_at_complete_user_turn() {
        use crate::models::message::{
            ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent,
        };
        let make_user = |text: &str| Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String(text.to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        };
        let make_assistant = |tool_id: Option<&str>| {
            let blocks = match tool_id {
                Some(id) => vec![ContentBlock::ToolUse {
                    id: id.to_string(),
                    name: "Bash".to_string(),
                    input: json!({}),
                }],
                None => vec![ContentBlock::Text {
                    text: "done".to_string(),
                }],
            };
            Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: "2024-01-15T10:30:01Z".to_string(),
                content: MessageContent::Assistant {
                    message: ApiAssistantMessage {
                        role: "assistant".to_string(),
                        content: blocks,
                        stop_reason: None,
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            }
        };
        // Three turns: [U, A(tool_use), TR] × 2 + [U, A(text)]
        let entries = vec![
            make_entry(
                TranscriptEntryType::UserMessage,
                serde_json::to_value(make_user("t1")).unwrap(),
            ),
            make_entry(
                TranscriptEntryType::AssistantMessage,
                serde_json::to_value(make_assistant(Some("tu_1"))).unwrap(),
            ),
            make_entry(
                TranscriptEntryType::ToolResult,
                json!({"tool_use_id": "tu_1", "output": "out1", "is_error": false}),
            ),
            make_entry(
                TranscriptEntryType::UserMessage,
                serde_json::to_value(make_user("t2")).unwrap(),
            ),
            make_entry(
                TranscriptEntryType::AssistantMessage,
                serde_json::to_value(make_assistant(Some("tu_2"))).unwrap(),
            ),
            make_entry(
                TranscriptEntryType::ToolResult,
                json!({"tool_use_id": "tu_2", "output": "out2", "is_error": false}),
            ),
            make_entry(
                TranscriptEntryType::UserMessage,
                serde_json::to_value(make_user("t3")).unwrap(),
            ),
            make_entry(
                TranscriptEntryType::AssistantMessage,
                serde_json::to_value(make_assistant(None)).unwrap(),
            ),
        ];

        // Raw cut (8-4=4) would start at turn 2's AssistantMessage; the
        // aligned cut starts at turn 2's UserMessage instead.
        let messages = rebuild_messages_from_transcript_limited(&entries, 4, None);
        assert!(!messages.is_empty());
        // First rebuilt message must be a plain user text message — never a
        // synthetic tool-result flush.
        match &messages[0].content {
            MessageContent::User { message, .. } => {
                assert_eq!(message.content, Value::String("t2".to_string()));
            }
            other => panic!("expected user text message first, got {:?}", other),
        }
    }

    #[test]
    fn test_rebuild_limited_zero_max_entries_yields_empty() {
        use crate::models::message::{ApiUserMessage, Message, MessageContent};
        let msg = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String("hello".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        };
        let entries = vec![make_entry(
            TranscriptEntryType::UserMessage,
            serde_json::to_value(&msg).unwrap(),
        )];
        assert!(rebuild_messages_from_transcript_limited(&entries, 0, Some("summary")).is_empty());
    }

    #[tokio::test]
    async fn test_rollback_does_not_truncate_concurrent_append() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let path = sessions_dir.join("race-session.jsonl");

        // Writer A's failed payload would have produced this exact length.
        let base = b"{\"complete\":\"line\"}\n";
        let payload = b"{\"partial\":\"write\"}\n";
        std::fs::write(&path, [base.as_slice(), payload.as_slice()].concat()).unwrap();
        let pre_write_len = base.len() as u64;

        // Writer B appends a complete entry after A's failed write.
        let other = b"{\"other\":\"writer\"}\n";
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            f.write_all(other).unwrap();
        }

        TranscriptWriter::rollback_append_if_owned(&path, pre_write_len, payload.len() as u64)
            .await;

        let content = std::fs::read(&path).unwrap();
        let expected = [base.as_slice(), payload.as_slice(), other.as_slice()].concat();
        assert_eq!(
            content, expected,
            "a concurrent append must survive another writer's rollback"
        );
    }

    #[tokio::test]
    async fn test_rollback_removes_own_payload_when_unchanged() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let path = sessions_dir.join("rollback-session.jsonl");

        let base = b"{\"complete\":\"line\"}\n";
        let payload = b"{\"partial\":\"write\"}\n";
        std::fs::write(&path, [base.as_slice(), payload.as_slice()].concat()).unwrap();

        TranscriptWriter::rollback_append_if_owned(&path, base.len() as u64, payload.len() as u64)
            .await;

        assert_eq!(std::fs::read(&path).unwrap(), base.to_vec());
    }

    #[test]
    fn test_load_surfaces_invalid_utf8_read_error() {
        let dir = CanonTestDir::new();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let path = sessions_dir.join("bad-utf8.jsonl");

        let valid = make_entry(TranscriptEntryType::UserMessage, json!({"content": "ok"}));
        let mut bytes = serde_json::to_string(&valid).unwrap().into_bytes();
        bytes.push(b'\n');
        bytes.extend_from_slice(b"{\"bad\": \xff\xfe}\n"); // invalid UTF-8
        std::fs::write(&path, bytes).unwrap();

        let err = TranscriptWriter::load_from_dir("bad-utf8", &sessions_dir)
            .expect_err("an unreadable line must surface as an error");
        assert!(
            err.to_string().contains("byte offset"),
            "error should locate the bad line: {err}"
        );
    }
}

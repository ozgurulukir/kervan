/// ToolResultStore — persists oversized tool outputs to disk.
///
/// When a tool result exceeds a caller-supplied threshold (the executor passes
/// the same character cap it uses to decide on truncation), the full content
/// is written to a file under the session directory and only a short preview
/// is kept in the conversation context. This prevents large outputs from
/// consuming the context window.
///
/// All thresholds are measured in **characters** so the persistence decision
/// agrees with the engine's char-based tool-result cap — a byte/char mismatch
/// would let escaping-inflated JSON fall through to destructive truncation
/// even though a store exists.
use std::path::PathBuf;

/// Preview size in characters: 2 KB.
pub const PREVIEW_CHARS: usize = 2_000;

/// A tool result that was persisted to disk.
pub struct PersistedOutput {
    /// First `PREVIEW_CHARS` characters of the original content.
    pub preview: String,
    /// Path to the file containing the full output.
    pub file_path: PathBuf,
    /// Total characters of the original content.
    pub total_chars: usize,
}

/// Manages on-disk persistence of large tool results.
pub struct ToolResultStore {
    /// Base directory: `~/.kervan/sessions/{session_id}/tool-results/`
    base_dir: PathBuf,
}

impl ToolResultStore {
    /// Create a ToolResultStore for the given session.
    ///
    /// The base directory is `~/.kervan/sessions/{session_id}/tool-results/`.
    /// It is created lazily on first persist.
    pub fn for_session(session_id: &str) -> Self {
        // No state root => empty base dir, and `persist` already refuses that
        // instead of writing under `/tmp` or a cwd-relative `./.kervan` (#669).
        let sessions_dir =
            crate::engine::session_persistence::default_sessions_dir().unwrap_or_default();
        let base_dir =
            crate::engine::session_persistence::session_directory_path(&sessions_dir, session_id)
                .map(|path| path.join("tool-results"))
                .unwrap_or_default();

        Self { base_dir }
    }

    /// Create with a custom base directory (useful for testing).
    pub fn with_base_dir(base_dir: PathBuf) -> Self {
        Self { base_dir }
    }

    /// Check whether the content exceeds the persist threshold (in characters).
    pub fn should_persist(&self, content: &str, threshold_chars: usize) -> bool {
        content.chars().count() > threshold_chars
    }

    /// Persist `content` to disk and return metadata for the caller to build
    /// the in-context replacement text.
    ///
    /// The file is named `{tool_use_id}.txt` (sanitised) to make it easy to
    /// correlate with the tool call.
    pub fn persist(&self, content: &str, tool_use_id: &str) -> std::io::Result<PersistedOutput> {
        if self.base_dir.as_os_str().is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cannot persist tool result for an invalid session ID",
            ));
        }

        // Sanitise tool_use_id for use as a filename
        let safe_id: String = tool_use_id
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let file_path = self.base_dir.join(format!("{}.txt", safe_id));

        crate::engine::session_persistence::atomic_write(&file_path, content)?;

        let preview: String = content.chars().take(PREVIEW_CHARS).collect();
        let total_chars = content.chars().count();

        Ok(PersistedOutput {
            preview,
            file_path,
            total_chars,
        })
    }

    /// Format a `PersistedOutput` into the replacement text that replaces the
    /// original tool output in the conversation context.
    pub fn format_persisted_output(&self, persisted: &PersistedOutput) -> String {
        let kb = persisted.total_chars / 1024;
        format!(
            "<persisted-output>\n\
             Output too large ({} KB). Full output saved to: {}\n\n\
             Preview (first 2KB):\n{}\n\
             </persisted-output>",
            kb,
            persisted.file_path.display(),
            persisted.preview,
        )
    }

    /// Convenience: persist + format in one call.
    ///
    /// `threshold_chars` must be the SAME cap the caller uses for its own
    /// truncation decision, so a result is either persisted or kept intact —
    /// never persisted-then-truncated by disagreeing thresholds.
    ///
    /// Returns `None` if the content is below the threshold (no persistence needed).
    pub fn persist_and_format(
        &self,
        content: &str,
        tool_use_id: &str,
        threshold_chars: usize,
    ) -> Option<String> {
        if !self.should_persist(content, threshold_chars) {
            return None;
        }
        match self.persist(content, tool_use_id) {
            Ok(persisted) => Some(self.format_persisted_output(&persisted)),
            Err(e) => {
                eprintln!("Warning: failed to persist tool result: {}", e);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Temp dir whose handed-out root is canonicalized so macOS `/var -> private/var`
    /// ancestors don't trip the symlink-prefix guard. In-tree symlinks stay untouched.
    struct CanonTestDir {
        _inner: TempDir,
        root: std::path::PathBuf,
    }

    impl CanonTestDir {
        fn new() -> Self {
            let inner = TempDir::new().unwrap();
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

    #[test]
    fn test_should_persist_below_threshold() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());
        assert!(!store.should_persist("short", 100));
    }

    #[test]
    fn test_should_persist_above_threshold() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());
        let long = "x".repeat(200);
        assert!(store.should_persist(&long, 100));
    }

    // Regression (issue #415, defect 3): thresholds are char-based, so
    // multi-byte content is judged by what the model actually sees.
    #[test]
    fn test_should_persist_counts_chars_not_bytes() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());
        // 100 four-byte chars = 400 bytes, but only 100 chars.
        let content = "😀".repeat(100);
        assert!(!store.should_persist(&content, 100));
        assert!(store.should_persist(&content, 99));
    }

    #[test]
    fn test_persist_creates_file() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());

        let content = "x".repeat(50);
        let result = store.persist(&content, "test-123").unwrap();

        assert!(result.file_path.exists());
        assert_eq!(std::fs::read_to_string(&result.file_path).unwrap(), content);
        assert_eq!(result.total_chars, 50);
    }

    #[test]
    fn test_persist_preview_truncation() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());

        let content = "abcdefghij".repeat(500); // 5000 chars
        let result = store.persist(&content, "test-456").unwrap();

        assert!(result.preview.chars().count() <= PREVIEW_CHARS);
        assert!(result.preview.starts_with("abcdefghij"));
    }

    #[test]
    fn test_format_persisted_output() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());

        let content = "x".repeat(4000);
        let persisted = store.persist(&content, "tool-789").unwrap();
        let formatted = store.format_persisted_output(&persisted);

        assert!(formatted.contains("<persisted-output>"));
        assert!(formatted.contains("3 KB"));
        assert!(formatted.contains("Preview (first 2KB)"));
        assert!(formatted.contains("</persisted-output>"));
    }

    #[test]
    fn test_persist_and_format_below_threshold() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());

        assert!(store
            .persist_and_format("short content", "abc", 1000)
            .is_none());
    }

    #[test]
    fn test_persist_and_format_above_threshold() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());

        let content = "x".repeat(500);
        let result = store.persist_and_format(&content, "abc", 10).unwrap();

        assert!(result.contains("<persisted-output>"));
    }

    #[test]
    fn test_sanitise_tool_use_id() {
        let dir = CanonTestDir::new();
        let store = ToolResultStore::with_base_dir(dir.path().to_path_buf());

        let content = "x".repeat(50);
        let result = store.persist(&content, "tool/use:id*bad").unwrap();

        // The filename should only contain safe characters
        let filename = result.file_path.file_name().unwrap().to_string_lossy();
        assert!(!filename.contains('/'));
        assert!(!filename.contains(':'));
        assert!(!filename.contains('*'));
    }

    #[test]
    fn test_invalid_session_id_refuses_persistence() {
        let store = ToolResultStore::for_session("../invalid-session");

        assert!(matches!(
            store.persist("sensitive output", "tool-1"),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput
        ));
    }
}

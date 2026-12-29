use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::tools::trait_def::*;

use super::path_utils::{out_of_cwd_target, resolve_and_validate_path};

const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// Hard ceiling on the caller-supplied line window (`offset` and `limit`).
/// Nothing legitimate reads a million lines in one call, and clamping at
/// parse time keeps every downstream `usize` computation bounded no matter
/// what the tool input (or a remote peer) sends — `u64::MAX` becomes a plain
/// end-of-file read instead of an `usize` overflow.
const MAX_LINE_WINDOW: u64 = 1_000_000;

/// FileReadTool - reads file content with optional line range
pub struct FileReadTool {
    additional_dirs: Vec<PathBuf>,
    /// Live out-of-cwd read grants (config seed + interactive approvals);
    /// consulted on every call so grants apply without a restart. The read
    /// twin of FileWrite/FileEdit's granted-dirs sharing.
    granted_dirs: Option<crate::permissions::GrantedSearchDirs>,
}

impl FileReadTool {
    pub fn new(additional_dirs: Vec<PathBuf>) -> Self {
        Self {
            additional_dirs,
            granted_dirs: None,
        }
    }

    /// Builder: share the daemon-wide granted-search-dirs list (the same
    /// list Glob/Grep consume) so interactive out-of-cwd read grants apply
    /// to later calls without a restart.
    pub fn with_granted_dirs(
        mut self,
        granted_dirs: crate::permissions::GrantedSearchDirs,
    ) -> Self {
        self.granted_dirs = Some(granted_dirs);
        self
    }
}

#[async_trait]
impl Tool for FileReadTool {
    fn name(&self) -> &str {
        "FileRead"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["Read"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "file_path": {
                    "type": "string",
                    "description": "The path to the file to read"
                },
                "offset": {
                    "type": "integer",
                    "description": "Line offset to start reading from (0-based)"
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of lines to read (capped at 1000000 by the tool)"
                }
            })),
            required: Some(vec!["file_path".to_string()]),
            description: Some("Read file content with optional line range".to_string()),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn boundary_target(&self, input: &Value, cwd: &Path) -> Option<(BoundaryAccess, PathBuf)> {
        let path = input.get("file_path")?.as_str()?;
        out_of_cwd_target(path, cwd, BoundaryAccess::Read).map(|t| (BoundaryAccess::Read, t))
    }

    fn with_scoped_grants(
        &self,
        read_grants: crate::permissions::GrantedSearchDirs,
        _write_grants: crate::permissions::GrantedWriteDirs,
    ) -> Option<std::sync::Arc<dyn Tool>> {
        Some(std::sync::Arc::new(
            FileReadTool::new(vec![]).with_granted_dirs(read_grants),
        ))
    }

    fn max_result_size_chars(&self) -> usize {
        200_000
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn prompt(&self) -> String {
        "Read the contents of a file. Supports reading specific line ranges with offset and limit parameters; `offset` in the result is the clamped, bounded start line actually returned.".to_string()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        match input.get("file_path").and_then(|v| v.as_str()) {
            Some(p) if !p.is_empty() => ValidationResult::Ok,
            _ => ValidationResult::Invalid {
                message: "Missing or empty 'file_path' field".to_string(),
                code: None,
            },
        }
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let file_path_str = input
            .get("file_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'file_path' field".to_string()))?;

        let mut extra_dirs = self.additional_dirs.clone();
        if let Some(granted) = &self.granted_dirs {
            if let Ok(dirs) = granted.read() {
                extra_dirs.extend(dirs.iter().cloned());
            }
        }
        // Boundary refusal = policy, not a malfunction (#1400): `Refused`
        // keeps it out of tool-health failure accounting.
        let resolved = resolve_and_validate_path(
            file_path_str,
            &context.cwd,
            &extra_dirs,
            BoundaryAccess::Read,
        )
        .map_err(ToolError::Refused)?;
        reject_oversized_file(&resolved).await?;

        let offset = input
            .get("offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .min(MAX_LINE_WINDOW) as usize;
        let limit = input
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|l| l.min(MAX_LINE_WINDOW));

        // Check file cache for full-file reads (no offset/limit)
        if offset == 0 && limit.is_none() {
            if let Some(ref cache_arc) = context.file_cache {
                let hit_stub = {
                    let mut cache = cache_arc.lock().await;
                    let status = cache.check(&resolved);
                    if status == crate::infra::file_cache::CacheStatus::Hit {
                        cache.touch(&resolved);
                        let stub = cache
                            .build_stub(&resolved)
                            .unwrap_or_else(|| "[File cache hit: content unchanged.]".to_string());
                        Some(stub)
                    } else {
                        None
                    }
                };

                if let Some(stub) = hit_stub {
                    // A cache hit returns a one-line stub, NOT the file body —
                    // so `lines_read` must be 0. Reporting the file's real line
                    // count here made the transcript claim lines were delivered
                    // that the model never saw (issue #415, defect 4); the stub
                    // text itself carries the cached file's line count.
                    return Ok(ToolResult {
                        data: json!({
                            "content": stub,
                            "file_path": resolved.to_string_lossy(),
                            "lines_read": 0,
                            "offset": 0,
                            "cache_hit": true,
                        }),
                        is_error: false,
                    });
                }

                // Miss or Changed — read the file WITHOUT holding the cache lock
                let content = tokio::fs::read_to_string(&resolved).await.map_err(|e| {
                    ToolError::ExecutionFailed(format!("Failed to read file: {}", e))
                })?;
                {
                    let mut cache = cache_arc.lock().await;
                    cache.record(&resolved, &content);
                }

                let lines: Vec<&str> = content.lines().collect();
                let total_lines = lines.len();
                let result_content = content;

                return Ok(ToolResult {
                    data: json!({
                        "content": result_content,
                        "file_path": resolved.to_string_lossy(),
                        "total_lines": total_lines,
                        "lines_read": total_lines,
                        "offset": 0,
                    }),
                    is_error: false,
                });
            }
        }

        // No cache or partial read — normal read
        let content = tokio::fs::read_to_string(&resolved)
            .await
            .map_err(|e| ToolError::ExecutionFailed(format!("Failed to read file: {}", e)))?;

        let lines: Vec<&str> = content.lines().collect();
        let total_lines = lines.len();

        // Both bounds are clamped to `MAX_LINE_WINDOW` above and `start` is
        // already bounded by `total_lines`, so this can never overflow; the
        // saturating add keeps it true even if a future caller bypasses the
        // parse-time clamp. `end >= start` always holds, so `lines_read` and
        // the slice below stay well-formed.
        let start = offset.min(total_lines);
        let end = match limit {
            Some(l) => start.saturating_add(l as usize).min(total_lines),
            None => total_lines,
        };

        let selected: &[&str] = lines.get(start..end).unwrap_or(&[]);
        let result_content = selected.join("\n");

        Ok(ToolResult {
            data: json!({
                "content": result_content,
                "file_path": resolved.to_string_lossy(),
                "total_lines": total_lines,
                "lines_read": end.saturating_sub(start),
                "offset": start,
            }),
            is_error: false,
        })
    }
}

/// Async on purpose: `call` runs on the shared runtime (AGENTS.md §3 D).
async fn reject_oversized_file(path: &std::path::Path) -> Result<(), ToolError> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|e| ToolError::ExecutionFailed(format!("Failed to inspect file: {}", e)))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(ToolError::ExecutionFailed(format!(
            "File exceeds the {MAX_FILE_BYTES} byte safety limit"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::TempDir;

    struct NoopProgress;
    #[async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _id: &str, _data: Value) {}
    }

    fn make_context(cwd: &std::path::Path) -> ToolContext {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        ToolContext {
            cwd: cwd.to_path_buf(),
            model: "test".to_string(),
            abort_signal: Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            locality: Default::default(),
            caller_node_urn: None,
        }
    }

    #[tokio::test]
    async fn test_read_entire_file() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(&file_path, "line1\nline2\nline3").unwrap();

        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({"file_path": file_path.to_str().unwrap()}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["content"], "line1\nline2\nline3");
        assert_eq!(result.data["total_lines"], 3);
    }

    #[tokio::test]
    async fn test_read_accepts_granted_dir() {
        let cwd = TempDir::new().unwrap();
        let granted_root = TempDir::new().unwrap();
        let granted: crate::permissions::GrantedSearchDirs =
            Arc::new(std::sync::RwLock::new(vec![granted_root
                .path()
                .to_path_buf()]));
        let tool = FileReadTool::new(vec![]).with_granted_dirs(granted);
        let ctx = make_context(cwd.path());
        let progress = NoopProgress;

        let target = granted_root.path().join("granted.txt");
        std::fs::write(&target, "granted read").unwrap();
        let result = tool
            .call(
                json!({"file_path": target.to_str().unwrap()}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
    }

    #[tokio::test]
    async fn test_read_rejects_out_of_cwd_without_grant() {
        let cwd = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(cwd.path());
        let progress = NoopProgress;

        let target = outside.path().join("denied.txt");
        std::fs::write(&target, "nope").unwrap();
        let err = tool
            .call(
                json!({"file_path": target.to_str().unwrap()}),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();

        assert!(
            matches!(err, ToolError::Refused(_)),
            "boundary refusal must be typed Refused, got: {err:?}"
        );
        let message = err.to_string();
        assert!(message.contains("outside the allowed working directories"));
        assert!(
            message.contains("permissions.additional_search_dirs"),
            "read boundary error must name the search knob: {message}"
        );
    }

    #[tokio::test]
    async fn test_read_with_offset_and_limit() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(&file_path, "a\nb\nc\nd\ne").unwrap();

        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({"file_path": file_path.to_str().unwrap(), "offset": 1, "limit": 2}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["content"], "b\nc");
        assert_eq!(result.data["lines_read"], 2);
        assert_eq!(result.data["offset"], 1);
    }

    #[tokio::test]
    async fn test_read_nonexistent_file() {
        let dir = TempDir::new().unwrap();
        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"file_path": "nonexistent.txt"}), &ctx, &progress)
            .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_read_path_traversal_rejected() {
        let dir = TempDir::new().unwrap();
        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"file_path": "../../etc/passwd"}), &ctx, &progress)
            .await;

        assert!(result.is_err());
    }

    #[test]
    fn test_file_read_properties() {
        let tool = FileReadTool::new(vec![]);
        assert_eq!(tool.name(), "FileRead");
        assert!(tool.is_read_only(&json!({})));
        assert!(tool.is_concurrency_safe(&json!({})));
    }

    /// Assert the payload is well-formed and internally consistent.
    fn assert_sane_payload(data: &Value) {
        let total_lines = data["total_lines"].as_u64().expect("total_lines") as usize;
        let lines_read = data["lines_read"].as_u64().expect("lines_read") as usize;
        let offset = data["offset"].as_u64().expect("offset") as usize;
        assert!(
            lines_read <= total_lines,
            "lines_read {lines_read} exceeds total_lines {total_lines}"
        );
        assert!(
            offset <= total_lines,
            "offset {offset} past total_lines {total_lines}"
        );
        let content = data["content"].as_str().expect("content");
        let delivered = if content.is_empty() {
            0
        } else {
            content.lines().count()
        };
        assert_eq!(delivered, lines_read, "content/line-count mismatch");
    }

    // Regression (issue #633): `limit` came straight from the tool input and
    // fed `start + limit`, so `limit: u64::MAX` overflowed `usize` and — with
    // `overflow-checks = true` + `panic = "abort"` — killed the daemon.
    #[tokio::test]
    async fn test_read_huge_limit_does_not_overflow() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("five.txt");
        std::fs::write(&file_path, "a\nb\nc\nd\ne").unwrap();

        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(dir.path());

        let result = tool
            .call(
                json!({
                    "file_path": file_path.to_str().unwrap(),
                    "offset": 1,
                    "limit": u64::MAX,
                }),
                &ctx,
                &NoopProgress,
            )
            .await
            .expect("huge limit must return a ToolResult, not abort");

        assert!(!result.is_error);
        assert_eq!(result.data["content"], "b\nc\nd\ne");
        assert_eq!(result.data["lines_read"], 4);
        assert_eq!(result.data["offset"], 1);
        assert_eq!(result.data["total_lines"], 5);
        assert_sane_payload(&result.data);
    }

    // Regression (issue #633): `offset` is caller-supplied too; a value past
    // EOF must clamp to EOF and yield an empty window, not a panic or a slice
    // out of bounds.
    #[tokio::test]
    async fn test_read_offset_past_eof_is_empty() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("three.txt");
        std::fs::write(&file_path, "a\nb\nc").unwrap();

        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(dir.path());

        for offset in [3u64, 4, u64::MAX] {
            let result = tool
                .call(
                    json!({
                        "file_path": file_path.to_str().unwrap(),
                        "offset": offset,
                        "limit": u64::MAX,
                    }),
                    &ctx,
                    &NoopProgress,
                )
                .await
                .unwrap_or_else(|e| panic!("offset {offset} errored: {e}"));

            assert!(!result.is_error);
            assert_eq!(result.data["content"], "", "offset {offset}");
            assert_eq!(result.data["lines_read"], 0, "offset {offset}");
            assert_eq!(result.data["total_lines"], 3, "offset {offset}");
            assert_sane_payload(&result.data);
        }
    }

    // Regression (issue #633): `limit: 0` must deliver zero lines while still
    // reporting the file's real line count (it also bypasses the full-file
    // cache path, which keys off `limit.is_none()`).
    #[tokio::test]
    async fn test_read_zero_limit_is_empty() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("three.txt");
        std::fs::write(&file_path, "a\nb\nc").unwrap();

        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(dir.path());

        let result = tool
            .call(
                json!({
                    "file_path": file_path.to_str().unwrap(),
                    "limit": 0,
                }),
                &ctx,
                &NoopProgress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["content"], "");
        assert_eq!(result.data["lines_read"], 0);
        assert_eq!(result.data["offset"], 0);
        assert_eq!(result.data["total_lines"], 3);
        assert_sane_payload(&result.data);
    }

    // Regression (issue #633): a zero-line file must stay a sane empty read
    // for both an absent and a huge `limit`.
    #[tokio::test]
    async fn test_read_empty_file_with_huge_limit() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("empty.txt");
        std::fs::write(&file_path, "").unwrap();

        let tool = FileReadTool::new(vec![]);
        let ctx = make_context(dir.path());

        for input in [
            json!({"file_path": file_path.to_str().unwrap()}),
            json!({"file_path": file_path.to_str().unwrap(), "limit": u64::MAX}),
            json!({"file_path": file_path.to_str().unwrap(), "offset": u64::MAX}),
        ] {
            let result = tool.call(input.clone(), &ctx, &NoopProgress).await.unwrap();
            assert!(!result.is_error, "input: {input}");
            assert_eq!(result.data["content"], "", "input: {input}");
            assert_eq!(result.data["lines_read"], 0, "input: {input}");
            assert_eq!(result.data["total_lines"], 0, "input: {input}");
            assert_sane_payload(&result.data);
        }
    }

    // Regression (issue #415, defect 4): a cache hit returns a one-line stub,
    // so the payload must not claim the file's full line count was read.
    #[tokio::test]
    async fn test_cache_hit_reports_zero_lines_read_with_flag() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("cached.txt");
        std::fs::write(&file_path, "line1\nline2\nline3\nline4\nline5").unwrap();

        let cache = Arc::new(tokio::sync::Mutex::new(
            crate::infra::file_cache::FileCache::default_capacity(),
        ));
        cache
            .lock()
            .await
            .record(&file_path, "line1\nline2\nline3\nline4\nline5");

        let mut ctx = make_context(dir.path());
        ctx.file_cache = Some(cache);

        let tool = FileReadTool::new(vec![]);
        let result = tool
            .call(
                json!({"file_path": file_path.to_str().unwrap()}),
                &ctx,
                &NoopProgress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        let content = result.data["content"].as_str().unwrap();
        assert!(content.contains("cache hit"), "content: {content}");
        // The stub must not re-deliver the file body.
        assert!(!content.contains("line3"));
        assert_eq!(result.data["lines_read"], 0);
        assert_eq!(result.data["cache_hit"], true);
        // No misleading total_lines claim on a stub payload.
        assert!(result.data.get("total_lines").is_none());
    }
}

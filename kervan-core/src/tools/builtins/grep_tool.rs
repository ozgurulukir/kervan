use async_trait::async_trait;
use ignore::WalkBuilder;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::path_utils::{out_of_cwd_target, resolve_and_validate_path};
use crate::tools::trait_def::*;

/// Maximum number of grep results before truncation
const MAX_RESULTS: usize = 500;
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// Cap on one content/context string; longer lines are cut and marked.
const MAX_LINE_BYTES: usize = 4096;
/// Cap on the sum of string bytes accumulated into a single result.
const MAX_TOTAL_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
/// Hard ceiling on caller-supplied `context_lines`. The context window is at
/// most `2 * MAX_CONTEXT_LINES + 1` lines, so this bounds both the size of a
/// result and the line arithmetic that computes it — an unbounded value used
/// to overflow `usize` in `line_idx + context_lines + 1` and abort the daemon.
const MAX_CONTEXT_LINES: u64 = 50;
/// Rough allowance per match for JSON keys, line numbers and structure.
const MATCH_OVERHEAD_BYTES: usize = 64;
const TRUNCATION_MARKER: &str = "...[truncated]";

/// Cut a line to `MAX_LINE_BYTES` on a UTF-8 boundary and append a marker.
fn truncate_line(line: &str) -> String {
    if line.len() <= MAX_LINE_BYTES {
        return line.to_string();
    }
    let mut end = MAX_LINE_BYTES;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + TRUNCATION_MARKER.len());
    out.push_str(&line[..end]);
    out.push_str(TRUNCATION_MARKER);
    out
}

/// A single grep match result
#[derive(Clone, Debug, Serialize)]
pub struct GrepMatch {
    pub file: String,
    pub line_number: usize,
    pub content: String,
    pub context: Vec<String>,
}

/// GrepTool — searches file contents using regex patterns.
/// Respects .gitignore rules via the `ignore` crate.
pub struct GrepTool {
    /// Extra directories (or files) this tool may search beyond the project
    /// cwd — seeded from `permissions.additional_search_dirs` and grown live
    /// by interactive "Always allow" grants (see [`crate::permissions`]).
    granted_dirs: crate::permissions::GrantedSearchDirs,
}

impl Default for GrepTool {
    fn default() -> Self {
        Self::new()
    }
}

impl GrepTool {
    pub fn new() -> Self {
        Self {
            granted_dirs: crate::permissions::GrantedSearchDirs::default(),
        }
    }

    /// Share the daemon-wide grant list so config seeds and interactive
    /// grants apply to this tool's boundary checks without a restart.
    pub fn with_granted_dirs(granted_dirs: crate::permissions::GrantedSearchDirs) -> Self {
        Self { granted_dirs }
    }
}

#[async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "GrepTool"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["Grep"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "pattern": {
                    "type": "string",
                    "description": "The regex pattern to search for"
                },
                "path": {
                    "type": "string",
                    "description": "Directory or file path to search (defaults to cwd)"
                },
                "include": {
                    "type": "string",
                    "description": "File name glob filter (e.g. *.rs)"
                },
                "context_lines": {
                    "type": "integer",
                    "description": "Number of context lines before and after each match (default 2, max 50)"
                }
            })),
            required: Some(vec!["pattern".to_string()]),
            description: Some(
                "Search file contents using regex. Returns matching lines with context."
                    .to_string(),
            ),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn boundary_target(&self, input: &Value, cwd: &Path) -> Option<(BoundaryAccess, PathBuf)> {
        let path = input.get("path")?.as_str()?;
        out_of_cwd_target(path, cwd, BoundaryAccess::Read).map(|t| (BoundaryAccess::Read, t))
    }

    fn with_scoped_grants(
        &self,
        read_grants: crate::permissions::GrantedSearchDirs,
        _write_grants: crate::permissions::GrantedWriteDirs,
    ) -> Option<std::sync::Arc<dyn Tool>> {
        Some(std::sync::Arc::new(GrepTool::with_granted_dirs(
            read_grants,
        )))
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn prompt(&self) -> String {
        "Search file contents using regex. Returns matching lines with context. \
         Use this to find code patterns, function definitions, imports, etc."
            .to_string()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        match input.get("pattern").and_then(|v| v.as_str()) {
            Some(p) if !p.is_empty() => ValidationResult::Ok,
            _ => ValidationResult::Invalid {
                message: "Missing or empty 'pattern' field".to_string(),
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
        let pattern = input
            .get("pattern")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'pattern' field".to_string()))?;

        let extra_dirs = self
            .granted_dirs
            .read()
            .map(|dirs| dirs.clone())
            .unwrap_or_default();
        let search_path = match input.get("path").and_then(|v| v.as_str()) {
            Some(p) => {
                // Boundary refusal = policy, not a malfunction (#1400).
                resolve_and_validate_path(p, &context.cwd, &extra_dirs, BoundaryAccess::Read)
                    .map_err(ToolError::Refused)?
            }
            None => context.cwd.clone(),
        };

        let include_glob = input.get("include").and_then(|v| v.as_str());
        let context_lines = input
            .get("context_lines")
            .and_then(|v| v.as_u64())
            .unwrap_or(2)
            .min(MAX_CONTEXT_LINES) as usize;

        // Offload synchronous filesystem I/O to blocking thread pool
        let search_path_clone = search_path.clone();
        let pattern_owned = pattern.to_string();
        let include_glob_owned = include_glob.map(|s| s.to_string());
        let result = tokio::task::spawn_blocking(move || {
            grep_search(
                &pattern_owned,
                &search_path_clone,
                include_glob_owned.as_deref(),
                context_lines,
                MAX_RESULTS,
            )
        })
        .await
        .map_err(|e| ToolError::ExecutionFailed(format!("Grep task panicked: {}", e)))??;

        Ok(ToolResult {
            data: json!({
                "matches": result.matches,
                "count": result.matches.len(),
                "truncated": result.truncated,
            }),
            is_error: false,
        })
    }
}

/// Core grep search algorithm.
///
/// Uses the `ignore` crate to walk files (respecting .gitignore) and the
/// `regex` crate to match lines. Returns up to `max_results` matches, plus a
/// `truncated` flag that is set only when further matches were cut off.
pub fn grep_search(
    pattern: &str,
    search_path: &Path,
    include_glob: Option<&str>,
    context_lines: usize,
    max_results: usize,
) -> Result<GrepResult, ToolError> {
    let regex = Regex::new(pattern)
        .map_err(|e| ToolError::ExecutionFailed(format!("Invalid regex: {}", e)))?;

    let mut matches = Vec::new();
    let mut accumulated_bytes = 0usize;

    let mut builder = WalkBuilder::new(search_path);
    builder.hidden(false).git_ignore(true).git_global(true);

    // Apply include glob filter if provided
    if let Some(glob_pattern) = include_glob {
        let mut types_builder = ignore::types::TypesBuilder::new();
        types_builder.add("custom", glob_pattern).map_err(|e| {
            ToolError::ExecutionFailed(format!("Invalid include glob '{}': {}", glob_pattern, e))
        })?;
        types_builder.select("custom");
        builder.types(types_builder.build().map_err(|e| {
            ToolError::ExecutionFailed(format!("Failed to build type matcher: {}", e))
        })?);
    }

    let walker = builder.build();

    // No cap check at the top of the walker loop: the inner check below
    // returns as soon as one match beyond the cap is found, which keeps
    // `truncated` correct even when the cap is filled exactly at the end
    // of a file (later files may still contain matches).
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };

        let path = entry.path();
        if !path.is_file() {
            continue;
        }

        if path
            .metadata()
            .map(|metadata| metadata.len() > MAX_FILE_BYTES)
            .unwrap_or(true)
        {
            continue;
        }

        // Read file content, skip binary/unreadable files
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let lines: Vec<&str> = content.lines().collect();
        for (line_idx, line) in lines.iter().enumerate() {
            if !regex.is_match(line) {
                continue;
            }

            // Hitting one match beyond the cap proves truncation happened.
            if matches.len() == max_results {
                return Ok(GrepResult {
                    matches,
                    truncated: true,
                });
            }

            let file = path.to_string_lossy().to_string();
            let line_content = truncate_line(line);

            // Budget this match before materializing context, so a huge
            // caller-supplied context_lines cannot inflate the result either.
            let mut match_bytes = line_content.len() + file.len() + MATCH_OVERHEAD_BYTES;
            if accumulated_bytes + match_bytes > MAX_TOTAL_OUTPUT_BYTES {
                return Ok(GrepResult {
                    matches,
                    truncated: true,
                });
            }

            // `context_lines` is clamped at the tool boundary, but this
            // function is public and takes any `usize`: saturating both ends
            // keeps the window computable and inside `lines` regardless.
            let start = line_idx.saturating_sub(context_lines);
            let end = line_idx
                .saturating_add(context_lines)
                .saturating_add(1)
                .min(lines.len());
            let mut context = Vec::new();
            for (i, l) in lines[start..end].iter().enumerate() {
                let ctx = truncate_line(&format!("{}: {}", start + i + 1, l));
                if accumulated_bytes + match_bytes + ctx.len() > MAX_TOTAL_OUTPUT_BYTES {
                    return Ok(GrepResult {
                        matches,
                        truncated: true,
                    });
                }
                match_bytes += ctx.len();
                context.push(ctx);
            }

            accumulated_bytes += match_bytes;
            matches.push(GrepMatch {
                file,
                line_number: line_idx + 1,
                content: line_content,
                context,
            });
        }
    }

    Ok(GrepResult {
        matches,
        truncated: false,
    })
}

/// Result of a grep search operation.
#[derive(Debug)]
pub struct GrepResult {
    pub matches: Vec<GrepMatch>,
    pub truncated: bool,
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

    #[test]
    fn test_grep_tool_properties() {
        let tool = GrepTool::new();
        assert_eq!(tool.name(), "GrepTool");
        assert_eq!(tool.aliases(), vec!["Grep"]);
        assert!(tool.is_read_only(&json!({})));
        assert!(tool.is_concurrency_safe(&json!({})));
    }

    #[test]
    fn test_grep_search_valid_regex() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.rs");
        std::fs::write(&file_path, "fn main() {\n    println!(\"hello\");\n}\n").unwrap();

        let results = grep_search("fn main", dir.path(), None, 2, 100).unwrap();
        assert_eq!(results.matches.len(), 1);
        assert_eq!(results.matches[0].line_number, 1);
        assert!(results.matches[0].content.contains("fn main"));
        assert!(!results.matches[0].file.is_empty());
        assert!(!results.truncated);
    }

    #[test]
    fn test_grep_search_invalid_regex() {
        let dir = TempDir::new().unwrap();
        let result = grep_search("[invalid", dir.path(), None, 2, 100);
        assert!(result.is_err());
        let err = result.unwrap_err();
        let msg = format!("{}", err);
        assert!(msg.contains("Invalid regex"));
    }

    #[test]
    fn test_grep_search_context_lines() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(
            &file_path,
            "line1\nline2\nline3\nMATCH\nline5\nline6\nline7\n",
        )
        .unwrap();

        let results = grep_search("MATCH", dir.path(), None, 2, 100).unwrap();
        assert_eq!(results.matches.len(), 1);
        assert_eq!(results.matches[0].line_number, 4);
        // Context should include 2 lines before and 2 lines after
        assert_eq!(results.matches[0].context.len(), 5); // lines 2,3,4,5,6
        assert!(results.matches[0].context[0].contains("line2"));
        assert!(results.matches[0].context[4].contains("line6"));
    }

    #[test]
    fn test_grep_search_result_truncation() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("many_matches.txt");
        let content: String = (0..20).map(|i| format!("match_line_{}\n", i)).collect();
        std::fs::write(&file_path, content).unwrap();

        // Limit to 5 results — 15 more exist, so truncated must be set
        let results = grep_search("match_line", dir.path(), None, 0, 5).unwrap();
        assert_eq!(results.matches.len(), 5);
        assert!(results.truncated);
    }

    #[test]
    fn test_grep_search_exact_limit_not_truncated() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("exactly_five.txt");
        let content: String = (0..5).map(|i| format!("match_line_{}\n", i)).collect();
        std::fs::write(&file_path, content).unwrap();

        // Exactly 5 matches with a limit of 5 — nothing was cut off
        let results = grep_search("match_line", dir.path(), None, 0, 5).unwrap();
        assert_eq!(results.matches.len(), 5);
        assert!(!results.truncated);
    }

    #[test]
    fn test_grep_search_truncation_across_files() {
        let dir = TempDir::new().unwrap();
        // File A fills the cap exactly; file B has one more match.
        std::fs::write(dir.path().join("a.txt"), "hit\nhit\nhit\nhit\nhit\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "hit\n").unwrap();

        let results = grep_search("hit", dir.path(), None, 0, 5).unwrap();
        assert_eq!(results.matches.len(), 5);
        assert!(results.truncated);
    }

    #[test]
    fn test_grep_search_skips_binary_files() {
        let dir = TempDir::new().unwrap();
        // Write a binary file
        let binary_path = dir.path().join("binary.bin");
        std::fs::write(&binary_path, [0u8, 1, 2, 255, 0, 128]).unwrap();
        // Write a text file
        let text_path = dir.path().join("text.txt");
        std::fs::write(&text_path, "searchable text\n").unwrap();

        let results = grep_search("searchable", dir.path(), None, 0, 100).unwrap();
        assert_eq!(results.matches.len(), 1);
        assert!(results.matches[0].file.contains("text.txt"));
    }

    #[test]
    fn test_grep_search_no_matches() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(&file_path, "hello world\n").unwrap();

        let results = grep_search("nonexistent_pattern", dir.path(), None, 2, 100).unwrap();
        assert!(results.matches.is_empty());
    }

    #[tokio::test]
    async fn test_grep_tool_rejects_path_outside_cwd() {
        let dir = TempDir::new().unwrap();
        let tool = GrepTool::new();
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        for path in ["../../etc", "/tmp", "../.."] {
            let result = tool
                .call(json!({"pattern": "x", "path": path}), &ctx, &progress)
                .await;
            assert!(result.is_err(), "expected rejection for path {:?}", path);
        }
    }

    #[tokio::test]
    async fn test_grep_tool_call_valid() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("code.rs");
        std::fs::write(&file_path, "fn hello() {}\nfn world() {}\n").unwrap();

        let tool = GrepTool::new();
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"pattern": "fn hello"}), &ctx, &progress)
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["count"], 1);
        assert!(!result.data["truncated"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_grep_tool_call_invalid_regex() {
        let dir = TempDir::new().unwrap();
        let tool = GrepTool::new();
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"pattern": "[invalid"}), &ctx, &progress)
            .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_grep_tool_validate_missing_pattern() {
        let tool = GrepTool::new();
        let dir = TempDir::new().unwrap();
        let ctx = make_context(dir.path());

        let result = tool.validate_input(&json!({}), &ctx).await;
        assert!(matches!(result, ValidationResult::Invalid { .. }));
    }

    #[tokio::test]
    async fn test_grep_tool_validate_empty_pattern() {
        let tool = GrepTool::new();
        let dir = TempDir::new().unwrap();
        let ctx = make_context(dir.path());

        let result = tool.validate_input(&json!({"pattern": ""}), &ctx).await;
        assert!(matches!(result, ValidationResult::Invalid { .. }));
    }

    // Regression (issue #633): `context_lines` came straight from the tool
    // input and fed `line_idx + context_lines + 1`, so `u64::MAX` overflowed
    // `usize` and — with `overflow-checks = true` + `panic = "abort"` — killed
    // the daemon.
    #[tokio::test]
    async fn test_grep_tool_huge_context_lines_does_not_overflow() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("body.txt"),
            "line1\nline2\nline3\nMATCH\nline5\nline6\nline7\n",
        )
        .unwrap();

        let tool = GrepTool::new();
        let ctx = make_context(dir.path());

        let result = tool
            .call(
                json!({"pattern": "MATCH", "context_lines": u64::MAX}),
                &ctx,
                &NoopProgress,
            )
            .await
            .expect("huge context_lines must return a ToolResult, not abort");

        assert!(!result.is_error);
        assert_eq!(result.data["count"], 1);
        let matches = result.data["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["line_number"], 4);
        // The window is clamped, so it can only be the whole (7-line) file.
        let context = matches[0]["context"].as_array().unwrap();
        assert!(
            context.len() <= 7,
            "context window escaped the file: {} entries",
            context.len()
        );
        assert_eq!(context.len(), 7);
        assert!(context[0].as_str().unwrap().contains("line1"));
        assert!(context[6].as_str().unwrap().contains("line7"));
    }

    // Regression (issue #633): `grep_search` is public and takes `context_lines`
    // directly, so the saturating arithmetic must hold for any `usize`.
    #[test]
    fn test_grep_search_saturates_huge_context_lines() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("body.txt"), "hit\nsecond\nthird\n").unwrap();

        let results = grep_search("hit", dir.path(), None, usize::MAX, 100).unwrap();
        assert_eq!(results.matches.len(), 1);
        assert_eq!(results.matches[0].line_number, 1);
        // One match line, both neighbours inside the file — nothing past EOF.
        assert_eq!(results.matches[0].context.len(), 3);
        assert!(results.matches[0].context[2].contains("third"));
    }

    // Regression (issue #633): a huge `context_lines` on a file with no match
    // (and on an empty file) must stay a plain empty result.
    #[test]
    fn test_grep_search_huge_context_lines_without_match() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("empty.txt"), "").unwrap();
        std::fs::write(dir.path().join("body.txt"), "alpha\nbeta\n").unwrap();

        let results = grep_search("absent", dir.path(), None, usize::MAX, 100).unwrap();
        assert!(results.matches.is_empty());
        assert!(!results.truncated);
    }

    #[test]
    fn test_grep_search_bounds_output_over_many_large_lines() {
        let dir = TempDir::new().unwrap();
        // 500 files, each with one match surrounded by large lines: the shape
        // that previously buffered hundreds of MB before any cap applied.
        let filler = "x".repeat(8 * 1024);
        let hit = format!("NEEDLE{}", "y".repeat(8 * 1024));
        let body = format!("{filler}\n{filler}\n{hit}\n{filler}\n{filler}\n");
        for i in 0..500 {
            std::fs::write(dir.path().join(format!("f{i}.txt")), &body).unwrap();
        }

        // A high count cap so only the byte cap can stop the accumulation.
        let results = grep_search("NEEDLE", dir.path(), None, 2, 100_000).unwrap();

        assert!(results.truncated, "byte cap must mark output truncated");
        assert!(
            results.matches.len() < 500,
            "byte cap must stop before all 500 matches were buffered"
        );
        let marker_len = TRUNCATION_MARKER.len();
        let mut total = 0usize;
        for m in &results.matches {
            assert!(m.content.len() <= MAX_LINE_BYTES + marker_len);
            for c in &m.context {
                assert!(c.len() <= MAX_LINE_BYTES + marker_len);
            }
            total += m.content.len() + m.file.len();
            total += m.context.iter().map(|c| c.len()).sum::<usize>();
        }
        assert!(total <= MAX_TOTAL_OUTPUT_BYTES, "accumulated {total} bytes");
    }
}

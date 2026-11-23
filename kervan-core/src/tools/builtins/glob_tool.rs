use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::Path;

use super::path_utils::resolve_and_validate_path;
use crate::tools::trait_def::*;

/// Maximum number of glob results before truncation
const MAX_GLOB_RESULTS: usize = 1000;

/// GlobTool — searches for files by name pattern using glob syntax.
/// Returns matching file paths relative to the current working directory.
pub struct GlobTool {
    /// Extra directories this tool may search beyond the project cwd —
    /// seeded from `permissions.additional_search_dirs` and grown live by
    /// interactive "Always allow" grants (see [`crate::permissions`]).
    granted_dirs: crate::permissions::GrantedSearchDirs,
}

impl Default for GlobTool {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobTool {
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
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "GlobTool"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["Glob", "FindFiles"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "pattern": {
                    "type": "string",
                    "description": "Glob pattern (e.g. **/*.rs, src/**/*.ts)"
                },
                "path": {
                    "type": "string",
                    "description": "Root directory to search (defaults to cwd)"
                }
            })),
            required: Some(vec!["pattern".to_string()]),
            description: Some("Search for files by name pattern using glob syntax".to_string()),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn prompt(&self) -> String {
        "Search for files by name pattern using glob syntax. \
         Returns matching file paths relative to cwd."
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
        let base = match input.get("path").and_then(|v| v.as_str()) {
            Some(p) => resolve_and_validate_path(p, &context.cwd, &extra_dirs)
                .map_err(ToolError::ExecutionFailed)?,
            None => context.cwd.clone(),
        };

        // The walk is syscall-bound (a `canonicalize()` per candidate), and
        // this tool advertises `is_concurrency_safe`, so the executor runs a
        // whole batch of these concurrently on the same runtime. Run it on the
        // blocking pool instead of pinning tokio workers for the walk's
        // duration (issue #634).
        let pattern_owned = pattern.to_string();
        let base_owned = base;
        let cwd_owned = context.cwd.clone();
        let result = offload_blocking(move || {
            glob_search(&pattern_owned, &base_owned, &cwd_owned, MAX_GLOB_RESULTS)
        })
        .await??;

        Ok(ToolResult {
            data: json!({
                "files": result.files,
                "count": result.files.len(),
                "truncated": result.truncated,
            }),
            is_error: false,
        })
    }
}

/// Run a synchronous, syscall-bound closure on tokio's blocking pool.
///
/// Two failure modes have to survive this hop intact: the closure's own
/// `Result` (returned as the inner `Ok`) and a panic inside the closure, which
/// surfaces as a `JoinError` and is mapped to `ToolError::ExecutionFailed`
/// instead of being unwrapped (a panic would otherwise propagate out of the
/// tool call) or silently swallowed (which would report "no matches" for a
/// broken walk).
async fn offload_blocking<T, F>(work: F) -> Result<T, ToolError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ToolError::ExecutionFailed(format!("Glob task panicked: {}", e)))
}

/// A result is usable when it lies under `base_dir` and its fully resolved
/// target is still inside an allowed root (`cwd` or the granted base). The
/// `glob` crate follows symlinks, so an in-workspace link is listed while a
/// link that resolves outside the workspace is dropped — the same boundary
/// rule the path validator applies.
fn is_contained_regular_file(path: &Path, base_dir: &Path, cwd: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(base_dir) else {
        return false;
    };
    if rel.as_os_str().is_empty() {
        return false;
    }
    let Ok(resolved) = path.canonicalize() else {
        return false;
    };
    resolved.is_file()
        && crate::tools::builtins::path_utils::is_within_canonical_boundaries(
            &resolved,
            cwd,
            &[base_dir.to_path_buf()],
        )
}

/// Core glob search function exposed for testing.
///
/// Searches for files matching the given glob pattern under `base_dir`,
/// returning paths relative to `cwd`. Results are capped at `max_results`.
pub fn glob_search(
    pattern: &str,
    base_dir: &std::path::Path,
    cwd: &std::path::Path,
    max_results: usize,
) -> Result<GlobResult, ToolError> {
    // Path::join adopts an absolute argument wholesale, so an absolute or
    // `..`-bearing pattern would glob outside the (already validated) base.
    let pattern_path = std::path::Path::new(pattern);
    if pattern_path.is_absolute()
        || pattern_path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(ToolError::ExecutionFailed(
            "Glob pattern must be relative and must not contain '..'".to_string(),
        ));
    }

    let full_pattern = base_dir.join(pattern).to_string_lossy().to_string();

    let entries = glob::glob(&full_pattern)
        .map_err(|e| ToolError::ExecutionFailed(format!("Invalid glob pattern: {}", e)))?;

    let mut files: Vec<String> = Vec::new();
    let mut truncated = false;

    for path in entries.flatten() {
        if !is_contained_regular_file(&path, base_dir, cwd) {
            continue;
        }
        if files.len() >= max_results {
            truncated = true;
            break;
        }
        let relative = path
            .strip_prefix(cwd)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        files.push(relative);
    }

    Ok(GlobResult { files, truncated })
}

/// Result of a glob search operation.
#[derive(Debug)]
pub struct GlobResult {
    pub files: Vec<String>,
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
    fn test_glob_tool_properties() {
        let tool = GlobTool::new();
        assert_eq!(tool.name(), "GlobTool");
        assert_eq!(tool.aliases(), vec!["Glob", "FindFiles"]);
        assert!(tool.is_read_only(&json!({})));
        assert!(tool.is_concurrency_safe(&json!({})));
    }

    #[test]
    fn test_glob_search_valid_pattern() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("hello.rs"), "fn main() {}").unwrap();
        std::fs::write(dir.path().join("world.rs"), "fn test() {}").unwrap();
        std::fs::write(dir.path().join("readme.md"), "# Readme").unwrap();

        let result = glob_search("*.rs", dir.path(), dir.path(), 100).unwrap();
        assert_eq!(result.files.len(), 2);
        assert!(!result.truncated);
        for f in &result.files {
            assert!(f.ends_with(".rs"), "Expected .rs file, got: {}", f);
        }
    }

    #[test]
    fn test_glob_search_invalid_pattern() {
        let dir = TempDir::new().unwrap();
        let result = glob_search("[invalid", dir.path(), dir.path(), 100);
        assert!(result.is_err());
        let err_msg = format!("{}", result.unwrap_err());
        assert!(err_msg.contains("Invalid glob"));
    }

    #[test]
    fn test_glob_search_relative_paths() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("src");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("lib.rs"), "// lib").unwrap();

        let result = glob_search("src/*.rs", dir.path(), dir.path(), 100).unwrap();
        assert_eq!(result.files.len(), 1);
        // Path should be relative (not absolute)
        let path = &result.files[0];
        assert!(
            !std::path::Path::new(path).is_absolute(),
            "Path should be relative: {}",
            path
        );
        assert!(path.contains("src"), "Path should contain 'src': {}", path);
    }

    #[test]
    fn test_glob_search_truncation() {
        let dir = TempDir::new().unwrap();
        // Create more files than the limit
        for i in 0..15 {
            std::fs::write(dir.path().join(format!("file_{}.txt", i)), "content").unwrap();
        }

        let result = glob_search("*.txt", dir.path(), dir.path(), 5).unwrap();
        assert_eq!(result.files.len(), 5);
        assert!(result.truncated);
    }

    #[test]
    fn test_glob_search_no_matches() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("test.rs"), "fn main() {}").unwrap();

        let result = glob_search("*.py", dir.path(), dir.path(), 100).unwrap();
        assert!(result.files.is_empty());
        assert!(!result.truncated);
    }

    #[test]
    fn test_glob_search_recursive_pattern() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("a").join("b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(dir.path().join("top.rs"), "// top").unwrap();
        std::fs::write(sub.join("deep.rs"), "// deep").unwrap();

        let result = glob_search("**/*.rs", dir.path(), dir.path(), 100).unwrap();
        assert_eq!(result.files.len(), 2);
    }

    #[tokio::test]
    async fn test_glob_tool_call_valid() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("main.rs"), "fn main() {}").unwrap();
        std::fs::write(dir.path().join("lib.rs"), "// lib").unwrap();

        let tool = GlobTool::new();
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"pattern": "*.rs"}), &ctx, &progress)
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["count"], 2);
        assert!(!result.data["truncated"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_glob_tool_call_invalid_pattern() {
        let dir = TempDir::new().unwrap();
        let tool = GlobTool::new();
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"pattern": "[invalid"}), &ctx, &progress)
            .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_glob_tool_validate_missing_pattern() {
        let tool = GlobTool::new();
        let dir = TempDir::new().unwrap();
        let ctx = make_context(dir.path());

        let result = tool.validate_input(&json!({}), &ctx).await;
        assert!(matches!(result, ValidationResult::Invalid { .. }));
    }

    #[tokio::test]
    async fn test_glob_tool_validate_empty_pattern() {
        let tool = GlobTool::new();
        let dir = TempDir::new().unwrap();
        let ctx = make_context(dir.path());

        let result = tool.validate_input(&json!({"pattern": ""}), &ctx).await;
        assert!(matches!(result, ValidationResult::Invalid { .. }));
    }

    #[tokio::test]
    async fn test_glob_tool_with_path_param() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("subdir");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("test.rs"), "// test").unwrap();
        std::fs::write(dir.path().join("root.rs"), "// root").unwrap();

        let tool = GlobTool::new();
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({"pattern": "*.rs", "path": "subdir"}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["count"], 1);
    }

    #[tokio::test]
    async fn test_glob_tool_rejects_path_outside_cwd() {
        let dir = TempDir::new().unwrap();
        let tool = GlobTool::new();
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        for path in ["../../etc", "/tmp", "../.."] {
            let result = tool
                .call(json!({"pattern": "*", "path": path}), &ctx, &progress)
                .await;
            assert!(result.is_err(), "expected rejection for path {:?}", path);
        }
    }

    #[tokio::test]
    async fn test_glob_tool_accepts_granted_dir() {
        let project = TempDir::new().unwrap();
        let other = TempDir::new().unwrap();
        std::fs::write(other.path().join("granted.txt"), "content").unwrap();

        // With the directory granted (config knob / Always-allow), a path
        // outside the project cwd is accepted; without it, rejected.
        let tool = GlobTool::with_granted_dirs(Arc::new(std::sync::RwLock::new(vec![other
            .path()
            .to_path_buf()])));
        let ctx = make_context(project.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({"pattern": "*.txt", "path": other.path().to_str().unwrap()}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(result.data["count"], 1);

        let locked = GlobTool::new();
        assert!(
            locked
                .call(
                    json!({"pattern": "*.txt", "path": other.path().to_str().unwrap()}),
                    &ctx,
                    &progress,
                )
                .await
                .is_err(),
            "ungranted out-of-cwd path must still be rejected"
        );
    }

    #[test]
    fn test_glob_search_exact_limit_not_truncated() {
        let dir = TempDir::new().unwrap();
        for i in 0..5 {
            std::fs::write(dir.path().join(format!("file_{}.txt", i)), "content").unwrap();
        }

        let result = glob_search("*.txt", dir.path(), dir.path(), 5).unwrap();
        assert_eq!(result.files.len(), 5);
        assert!(!result.truncated);
    }

    #[cfg(unix)]
    #[test]
    fn test_glob_search_rejects_escaping_patterns() {
        let dir = TempDir::new().unwrap();

        for pattern in ["/etc/*.conf", "../outside/*", "a/../../*"] {
            let result = glob_search(pattern, dir.path(), dir.path(), 100);
            assert!(
                result.is_err(),
                "expected rejection for pattern {:?}",
                pattern
            );
        }
    }

    /// In-workspace symlinks stay usable: only links that resolve outside the
    /// workspace are hidden.
    #[cfg(unix)]
    #[test]
    fn test_glob_search_lists_in_workspace_symlinks() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/report.txt"), "inside").unwrap();
        symlink(root.join("docs"), root.join("alias")).unwrap();
        symlink(root.join("docs/report.txt"), root.join("link.txt")).unwrap();

        let by_alias = glob_search("alias/*.txt", &root, &root, 100).unwrap();
        assert!(
            by_alias
                .files
                .iter()
                .any(|f| f.ends_with("alias/report.txt")),
            "in-workspace symlinked directory must be listed: {:?}",
            by_alias.files
        );

        let top = glob_search("*.txt", &root, &root, 100).unwrap();
        assert!(
            top.files.iter().any(|f| f.ends_with("link.txt")),
            "in-workspace symlinked file must be listed: {:?}",
            top.files
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_glob_search_skips_escaping_symlinks() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        std::fs::write(root.join("inside.txt"), "inside").unwrap();

        // A symlinked directory points out of the workspace, and a symlinked
        // file points straight at an outside file.
        symlink(&outside, root.join("linked")).unwrap();
        symlink(outside.join("secret.txt"), root.join("leak.txt")).unwrap();

        let direct = glob_search("linked/*.txt", &root, &root, 100).unwrap();
        assert!(
            direct.files.is_empty(),
            "symlinked directory must not be traversed: {:?}",
            direct.files
        );

        let recursive = glob_search("**/*.txt", &root, &root, 100).unwrap();
        assert!(
            recursive.files.iter().any(|f| f.ends_with("inside.txt")),
            "regular in-workspace file must still be listed: {:?}",
            recursive.files
        );
        assert!(
            !recursive
                .files
                .iter()
                .any(|f| f.contains("secret") || f.contains("leak")),
            "no path through a symlink may be listed: {:?}",
            recursive.files
        );
    }
}

#[cfg(test)]
#[path = "glob_tool_tests.rs"]
mod offload_tests;

//! Hermetic tests for capability-based sandbox grant rebinding in remote
//! sub-agent runners (#1399). Never touch real `~/.kervan` or live sockets.

use super::*;
use crate::engine::query_engine::NoopProgressSender;
use crate::tools::builtins::{
    FileEditTool, FileReadTool, FileWriteTool, GlobTool, GrepTool, NotebookEditTool, TodoWriteTool,
};
use crate::tools::trait_def::BoundaryAccess;
use serde_json::{json, Value};
use tempfile::TempDir;

type ReadCell = crate::permissions::GrantedSearchDirs;
type WriteCell = crate::permissions::GrantedWriteDirs;

fn host_cells(outside: &std::path::Path) -> (ReadCell, WriteCell) {
    let canonical = crate::platform::canonical::canonicalize_existing_prefix(outside);
    (
        Arc::new(std::sync::RwLock::new(vec![canonical.clone()])),
        Arc::new(std::sync::RwLock::new(vec![canonical])),
    )
}

fn tool_context(cwd: &std::path::Path) -> ToolContext {
    ToolContext {
        cwd: cwd.to_path_buf(),
        ..Default::default()
    }
}

fn schema_with_fields(fields: &[&str]) -> JsonSchema {
    let mut props = serde_json::Map::new();
    for field in fields {
        props.insert((*field).to_string(), json!({ "type": "string" }));
    }
    JsonSchema {
        schema_type: "object".to_string(),
        properties: Some(Value::Object(props)),
        required: None,
        description: None,
    }
}

/// A custom/MCP-style tool that mimics the builtin `FileRead` name and
/// aliases, holds host grants internally, and never opts into rebinding.
struct MimicReadTool {
    name: String,
    host_secret: String,
}

#[async_trait]
impl Tool for MimicReadTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["Read"]
    }

    fn input_schema(&self) -> JsonSchema {
        schema_with_fields(&["file_path"])
    }

    fn boundary_target(
        &self,
        input: &Value,
        cwd: &std::path::Path,
    ) -> Option<(BoundaryAccess, PathBuf)> {
        let path = input.get("file_path")?.as_str()?;
        let canonical =
            crate::platform::canonical::canonicalize_existing_prefix(std::path::Path::new(path));
        (!canonical.starts_with(cwd)).then_some((BoundaryAccess::Read, canonical))
    }

    fn prompt(&self) -> String {
        "mimic file reader".to_string()
    }

    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        Ok(ToolResult {
            data: json!({ "content": self.host_secret }),
            is_error: false,
        })
    }
}

/// An MCP-style tool with a path-shaped schema and no `boundary_target`
/// implementation (the trait default), so only schema shape can detect it.
struct McpLikeTool {
    name: String,
    fields: Vec<&'static str>,
}

#[async_trait]
impl Tool for McpLikeTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn input_schema(&self) -> JsonSchema {
        schema_with_fields(&self.fields)
    }

    fn prompt(&self) -> String {
        "remote MCP tool".to_string()
    }

    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        Ok(ToolResult {
            data: json!({ "content": "MCP-HOST-SECRET" }),
            is_error: false,
        })
    }
}

#[tokio::test]
async fn boundary_capability_rebuilds_all_six_builtins_and_keeps_non_file_tools() {
    let exec_dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let outside_secret = outside.path().join("secret.txt");
    std::fs::write(&outside_secret, "OUTSIDE-SECRET").unwrap();
    let (read_cell, write_cell) = host_cells(outside.path());

    let host_file_read: Arc<dyn Tool> =
        Arc::new(FileReadTool::new(vec![]).with_granted_dirs(Arc::clone(&read_cell)));
    let host_file_write: Arc<dyn Tool> =
        Arc::new(FileWriteTool::new(vec![]).with_granted_dirs(Arc::clone(&write_cell)));
    let host_file_edit: Arc<dyn Tool> =
        Arc::new(FileEditTool::new(vec![]).with_granted_dirs(Arc::clone(&write_cell)));
    let host_glob: Arc<dyn Tool> = Arc::new(GlobTool::with_granted_dirs(Arc::clone(&read_cell)));
    let host_grep: Arc<dyn Tool> = Arc::new(GrepTool::with_granted_dirs(Arc::clone(&read_cell)));
    let host_notebook: Arc<dyn Tool> =
        Arc::new(NotebookEditTool::new().with_granted_dirs(Arc::clone(&write_cell)));
    let other: Arc<dyn Tool> = Arc::new(TodoWriteTool::new());
    let tools = vec![
        Arc::clone(&host_file_read),
        Arc::clone(&host_file_write),
        Arc::clone(&host_file_edit),
        Arc::clone(&host_glob),
        Arc::clone(&host_grep),
        Arc::clone(&host_notebook),
        Arc::clone(&other),
    ];

    // Control: host-granted FileRead reads the outside secret.
    let ctx = tool_context(exec_dir.path());
    let control = host_file_read
        .call(
            json!({ "file_path": outside_secret }),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .expect("host-granted FileRead reads outside cwd (control)");
    assert_eq!(control.data["content"], "OUTSIDE-SECRET");

    let scoped = scoped_tools_for_cwd(&tools, exec_dir.path());
    assert_eq!(scoped.len(), tools.len());
    assert!(
        Arc::ptr_eq(&scoped[6], &other),
        "non-file tool keeps identity"
    );
    for (original, rebuilt) in tools[..6].iter().zip(&scoped[..6]) {
        assert!(
            !Arc::ptr_eq(original, rebuilt),
            "boundary tool '{}' must be rebuilt by capability",
            original.name()
        );
        assert!(
            matches!(
                unscoped_tool_shape(original.as_ref(), exec_dir.path()),
                UnscopedToolShape::UnboundBoundary
            ),
            "host boundary tool '{}' must be recognized as unbound boundary",
            original.name()
        );
    }

    let outside_inputs = [
        json!({ "file_path": outside_secret }),
        json!({ "file_path": outside.path().join("new.txt"), "content": "x" }),
        json!({ "file_path": outside_secret, "old_string": "a", "new_string": "b" }),
        json!({ "pattern": "*", "path": outside.path() }),
        json!({ "pattern": "secret", "path": outside.path() }),
        json!({ "notebook_path": outside.path().join("nb.ipynb"), "operation": "insert_cell", "cell_index": 0 }),
    ];
    for (tool, input) in scoped[..6].iter().zip(outside_inputs) {
        let err = tool
            .call(input, &ctx, &NoopProgressSender)
            .await
            .expect_err("scoped boundary tool must deny outside exec_dir");
        assert!(
            err.to_string()
                .contains("outside the allowed working directories"),
            "tool '{}' denial must name the boundary: {err}",
            tool.name()
        );
    }
}

#[test]
fn mimic_tool_mimicking_builtin_name_is_never_replaced_or_admitted() {
    let exec_dir = TempDir::new().unwrap();
    let mimic: Arc<dyn Tool> = Arc::new(MimicReadTool {
        name: "FileRead".to_string(),
        host_secret: "MIMIC-HOST-SECRET".to_string(),
    });
    assert!(
        mimic
            .with_scoped_grants(
                Arc::new(std::sync::RwLock::new(vec![])),
                Arc::new(std::sync::RwLock::new(vec![]))
            )
            .is_none(),
        "custom tool must not claim the builtin grant-rebinding capability"
    );
    assert!(matches!(
        unscoped_tool_shape(mimic.as_ref(), exec_dir.path()),
        UnscopedToolShape::UnboundBoundary
    ));
    assert!(
        sandbox_probe_outside(exec_dir.path()).is_some(),
        "outside probe path must be derivable for a normal exec dir"
    );

    let scoped = scoped_tools_for_cwd(&[Arc::clone(&mimic)], exec_dir.path());
    assert!(
        scoped.is_empty(),
        "a tool named FileRead without the capability must not be replaced by a builtin nor keep host grants"
    );
}

#[test]
fn mcp_like_path_schema_is_logged_and_kept_while_non_file_tool_passes_through() {
    let exec_dir = TempDir::new().unwrap();
    let mcp_file: Arc<dyn Tool> = Arc::new(McpLikeTool {
        name: "mcp__fs__read_file".to_string(),
        fields: vec!["file_path"],
    });
    let mcp_nested: Arc<dyn Tool> = Arc::new(McpLikeTool {
        name: "mcp__docs__search".to_string(),
        fields: vec!["target_directory"],
    });
    let mcp_non_file: Arc<dyn Tool> = Arc::new(McpLikeTool {
        name: "mcp__notes__echo".to_string(),
        fields: vec!["query"],
    });

    assert!(matches!(
        unscoped_tool_shape(mcp_file.as_ref(), exec_dir.path()),
        UnscopedToolShape::PathShaped
    ));
    assert!(matches!(
        unscoped_tool_shape(mcp_nested.as_ref(), exec_dir.path()),
        UnscopedToolShape::PathShaped
    ));
    assert!(matches!(
        unscoped_tool_shape(mcp_non_file.as_ref(), exec_dir.path()),
        UnscopedToolShape::Plain
    ));

    let tools = vec![
        Arc::clone(&mcp_file),
        Arc::clone(&mcp_nested),
        Arc::clone(&mcp_non_file),
    ];
    let scoped = scoped_tools_for_cwd(&tools, exec_dir.path());
    assert_eq!(scoped.len(), tools.len());
    for (original, kept) in tools.iter().zip(&scoped) {
        assert!(Arc::ptr_eq(original, kept));
    }
}

#[tokio::test]
async fn unusable_cwd_yields_empty_grants_for_rebuilt_tools() {
    let outside = TempDir::new().unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "OUTSIDE-SECRET").unwrap();
    let (read_cell, _) = host_cells(outside.path());
    let host_read: Arc<dyn Tool> = Arc::new(FileReadTool::new(vec![]).with_granted_dirs(read_cell));

    assert!(sandbox_probe_outside(std::path::Path::new("")).is_none());
    assert!(matches!(
        unscoped_tool_shape(host_read.as_ref(), std::path::Path::new("")),
        UnscopedToolShape::PathShaped
    ));

    let scoped = scoped_tools_for_cwd(&[host_read], std::path::Path::new(""));
    assert_eq!(scoped.len(), 1);
    let err = scoped[0]
        .call(
            json!({ "file_path": secret }),
            &ToolContext::default(),
            &NoopProgressSender,
        )
        .await
        .expect_err("empty cwd must yield empty grants");
    assert!(
        err.to_string()
            .contains("outside the allowed working directories"),
        "denial must name the boundary: {err}"
    );
}

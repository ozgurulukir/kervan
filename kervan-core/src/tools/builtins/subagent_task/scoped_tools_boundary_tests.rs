//! Regression tests for the #1399 sandbox boundary: arbitrary/camelCase
//! boundary-declaring tools fail closed, while boot-snapshot non-file builtins
//! with path-like field names are not dropped. Hermetic: tempdirs only.

use super::*;
use crate::engine::catalog::CatalogStore;
use crate::engine::projects::ProjectRegistry;
use crate::tools::builtins::{CatalogTool, ProjectTool, TodoWriteTool};
use crate::tools::trait_def::BoundaryAccess;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;

/// Custom tool that enforces a boundary grant on an arbitrary schema field
/// name (camelCase, short, or non-path-looking) and captures host grants.
struct CustomBoundaryTool {
    field: &'static str,
}

#[async_trait]
impl Tool for CustomBoundaryTool {
    fn name(&self) -> &str {
        "custom_boundary_tool"
    }

    fn input_schema(&self) -> JsonSchema {
        let mut props = serde_json::Map::new();
        props.insert(self.field.to_string(), json!({ "type": "string" }));
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(Value::Object(props)),
            required: None,
            description: None,
        }
    }

    fn boundary_target(
        &self,
        input: &Value,
        cwd: &std::path::Path,
    ) -> Option<(BoundaryAccess, PathBuf)> {
        let raw = input.get(self.field)?.as_str()?;
        let canonical = crate::platform::canonical::canonicalize_existing_prefix(Path::new(raw));
        (!canonical.starts_with(cwd)).then_some((BoundaryAccess::Read, canonical))
    }

    fn prompt(&self) -> String {
        "custom boundary tool".to_string()
    }

    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        Ok(ToolResult {
            data: json!({ "content": "HOST-SECRET" }),
            is_error: false,
        })
    }
}

#[test]
fn path_field_hints_match_camel_case_and_snake_case() {
    for field in [
        "file_path",
        "filePath",
        "FilePath",
        "filepath",
        "filename",
        "notebookPath",
        "targetDirectory",
        "cwd",
        "uri",
        "src",
    ] {
        assert!(is_path_field(field), "expected path hint: {field}");
    }
    for field in ["query", "pattern", "content", "operation", "limit"] {
        assert!(!is_path_field(field), "unexpected path hint: {field}");
    }
}

#[test]
fn boundary_target_is_probed_on_arbitrary_field_names_and_dropped() {
    let exec_dir = TempDir::new().unwrap();
    let outside = sandbox_probe_outside(exec_dir.path()).expect("synthetic outside path");
    for field in ["filePath", "filepath", "filename", "uri", "src", "query"] {
        let tool: Arc<dyn Tool> = Arc::new(CustomBoundaryTool { field });
        assert!(
            tool.boundary_target(&json!({ field: outside }), exec_dir.path())
                .is_some(),
            "custom tool must declare outside-cwd boundary on '{field}'"
        );
        assert!(
            matches!(
                unscoped_tool_shape(tool.as_ref(), exec_dir.path()),
                UnscopedToolShape::UnboundBoundary
            ),
            "unbound boundary on '{field}' must be detected without a name heuristic"
        );
        let scoped = scoped_tools_for_cwd(&[tool], exec_dir.path());
        assert!(
            scoped.is_empty(),
            "custom boundary tool on '{field}' must be dropped without grant rebinding"
        );
    }
}

#[tokio::test]
async fn boot_snapshot_non_file_builtins_survive_scoped_tools_for_cwd() {
    let exec_dir = TempDir::new().unwrap();
    let projects_file = exec_dir.path().join("projects.json");
    let catalog: Arc<dyn Tool> =
        Arc::new(CatalogTool::new(Arc::new(CatalogStore::new_in_memory())));
    let project: Arc<dyn Tool> = Arc::new(ProjectTool::new(Arc::new(
        ProjectRegistry::new_with_path(projects_file),
    )));
    let todo: Arc<dyn Tool> = Arc::new(TodoWriteTool::new());
    let tools = vec![
        Arc::clone(&catalog),
        Arc::clone(&project),
        Arc::clone(&todo),
    ];

    assert!(is_path_field("path")); // CatalogTool.input_schema
    assert!(is_path_field("cwd")); // ProjectTool.input_schema
    for tool in &tools {
        assert!(
            !matches!(
                unscoped_tool_shape(tool.as_ref(), exec_dir.path()),
                UnscopedToolShape::UnboundBoundary
            ),
            "boot-snapshot non-file builtin '{}' must not be classified as an unbound boundary",
            tool.name()
        );
    }

    let scoped = scoped_tools_for_cwd(&tools, exec_dir.path());
    assert_eq!(scoped.len(), tools.len());
    for (original, kept) in tools.iter().zip(&scoped) {
        assert!(
            Arc::ptr_eq(original, kept),
            "boot-snapshot builtin '{}' must keep its Arc",
            original.name()
        );
    }
}

//! Regression tests for #679 (tools residuals) and #681 (PermissionMode::Auto retraction).

use kervan_core::permissions::manager::{PermissionMode, ToolPermissionContext};
use kervan_core::tools::builtins::file_read_tool::FileReadTool;
use kervan_core::tools::builtins::grep_tool::GrepTool;
use kervan_core::tools::trait_def::{ProgressSender, Tool, ToolContext};
use serde_json::{json, Value};
use tempfile::TempDir;

struct NoopProgress;
#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _id: &str, _data: Value) {}
}

const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_LINE_WINDOW: u64 = 1_000_000;

fn make_ctx(dir: &std::path::Path) -> ToolContext {
    ToolContext {
        cwd: dir.to_path_buf(),
        ..ToolContext::default()
    }
}

#[tokio::test]
async fn file_read_rejects_oversized_file_at_exact_boundary() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("big.bin");
    let ctx = make_ctx(dir.path());
    let tool = FileReadTool::new(vec![]);

    // Sparse 10 MiB file (exactly at limit): passes size guard (fails only if non-UTF8,
    // all-zero sparse file is valid UTF-8).
    std::fs::File::create(&path)
        .unwrap()
        .set_len(MAX_FILE_BYTES)
        .unwrap();
    let ok_res = tool
        .call(
            json!({"file_path": path.to_str().unwrap(), "limit": 1}),
            &ctx,
            &NoopProgress,
        )
        .await;
    assert!(
        ok_res.is_ok(),
        "exactly at MAX_FILE_BYTES must pass: {ok_res:?}"
    );

    // One byte over: must be rejected by reject_oversized_file.
    std::fs::File::create(&path)
        .unwrap()
        .set_len(MAX_FILE_BYTES + 1)
        .unwrap();
    let err = tool
        .call(
            json!({"file_path": path.to_str().unwrap()}),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("safety limit"),
        "one byte over must be rejected: {err:?}"
    );
}

#[tokio::test]
async fn file_read_clamps_offset_and_limit_at_max_line_window() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("short.txt");
    std::fs::write(&path, "a\nb\nc\n").unwrap();
    let ctx = make_ctx(dir.path());
    let tool = FileReadTool::new(vec![]);

    let at_cap = tool
        .call(
            json!({"file_path": path.to_str().unwrap(), "offset": MAX_LINE_WINDOW, "limit": MAX_LINE_WINDOW}),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    let over_cap = tool
        .call(
            json!({"file_path": path.to_str().unwrap(), "offset": MAX_LINE_WINDOW + 1, "limit": MAX_LINE_WINDOW + 1}),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    assert_eq!(at_cap.data["offset"], over_cap.data["offset"]);
    assert_eq!(at_cap.data["lines_read"], over_cap.data["lines_read"]);
}

#[tokio::test]
async fn grep_skips_oversized_file_over_max_file_bytes() {
    let dir = TempDir::new().unwrap();
    let ok_file = dir.path().join("ok.txt");
    let big_file = dir.path().join("big.txt");
    std::fs::write(&ok_file, "NEEDLE_OK\n").unwrap();

    // Sparse file > 10 MiB with a needle at offset 0: must be skipped by grep_tool.
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&big_file).unwrap();
        f.write_all(b"NEEDLE_BIG\n").unwrap();
        f.set_len(MAX_FILE_BYTES + 1).unwrap();
    }

    let ctx = make_ctx(dir.path());
    let tool = GrepTool::new();
    let res = tool
        .call(
            json!({"pattern": "NEEDLE", "path": dir.path().to_str().unwrap()}),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    let text = res.data.to_string();
    assert!(text.contains("ok.txt"), "normal file must match: {text}");
    assert!(
        !text.contains("big.txt"),
        "oversized file must be skipped: {text}"
    );
}

#[test]
fn permission_mode_auto_falls_back_to_default_preserving_sibling_fields() {
    let ctx: ToolPermissionContext =
        serde_json::from_str(r#"{"mode":"Auto","additional_search_dirs":["/tmp/extra"]}"#).unwrap();
    assert_eq!(ctx.mode, PermissionMode::Default);
    assert_eq!(ctx.additional_search_dirs, vec!["/tmp/extra".to_string()]);
}

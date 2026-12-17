//! Tool/discovery/document handlers (#1193): file reads happen on the blocking
//! pool before the writer lock, and no reply send is silently discarded.
#[cfg(test)]
#[path = "tools_upload_tests.rs"]
mod tests;

use std::path::PathBuf;

use kervan_core::ipc::protocol::RequestId;
use kervan_core::{discovery, doc_upload, engine};

use super::JSONRPC_APP_ERROR;
use super::{report_send, WriterRef};
use crate::SharedState;

pub(super) async fn scm_list_tools(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let tl: Vec<serde_json::Value> = shared
        .tool_registry
        .snapshot()
        .iter()
        .map(|t| {
            let ty = if t.name().starts_with(kervan_core::mcp::MCP_TOOL_PREFIX) {
                "mcp"
            } else {
                "builtin"
            };
            serde_json::json!({
                "name": t.name(),
                "description": t.prompt(),
                "type": ty,
                "deferred": t.is_deferred(),
            })
        })
        .collect();
    let mut conn_guard = writer.lock().await;
    report_send(
        "list tools",
        conn_guard
            .send_response(id, serde_json::json!({"tools": tl, "count": tl.len()}))
            .await,
    );
}

pub(super) async fn scm_list_skills(
    shared: &SharedState,
    work_cwd: &PathBuf,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    // #330 (Option A): the operator-facing listing honours the same workspace
    // trust snapshot as the Skill tool and the catalog skill layer — an
    // untrusted workspace's project-scope skills are hidden in fail-closed
    // mode and merely audited in shadow mode. Operators audit untrusted
    // skills via `kervan trust list` + the filesystem instead of an ungated
    // listing shortcut.
    let trust_gate = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .trust_gate
        .clone();
    let s = discovery::skills::discover_skills_gated(work_cwd, Some(&trust_gate)).await;
    let mut conn_guard = writer.lock().await;
    report_send(
        "list skills",
        conn_guard
            .send_response(id, serde_json::json!({"skills": s, "count": s.len()}))
            .await,
    );
}

pub(super) async fn scm_list_plugins(work_cwd: &PathBuf, writer: WriterRef<'_>, id: RequestId) {
    let p = discovery::plugins::discover_plugins(work_cwd).await;
    let mut conn_guard = writer.lock().await;
    report_send(
        "list plugins",
        conn_guard
            .send_response(id, serde_json::json!({"plugins": p, "count": p.len()}))
            .await,
    );
}

/// Open/stat/read/base64 off the async runtime. The handler calls this with
/// no writer guard held (#1193); the 10 MB synchronous read used to stall
/// every other writer on the connection.
async fn read_attachment(file_path: String) -> Result<serde_json::Value, String> {
    let path = PathBuf::from(&file_path);
    match tokio::task::spawn_blocking(move || doc_upload::build_attachment_from_file(&path)).await {
        Ok(Ok(attachment)) => Ok(attachment),
        Ok(Err(error)) => Err(format!("Document upload failed: {error}")),
        Err(error) => Err(format!("Document upload failed: {error}")),
    }
}

pub(super) async fn scm_doc_upload(writer: WriterRef<'_>, id: RequestId, file_path: String) {
    // Compute first, lock only for the reply state mutation (evolution.rs #40).
    let outcome = read_attachment(file_path.clone()).await;
    let mut conn_guard = writer.lock().await;
    let result = match outcome {
        Ok(attachment) => {
            conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "attachment": attachment,
                        "file_path": file_path,
                    }),
                )
                .await
        }
        Err(message) => {
            conn_guard
                .send_error(Some(id), JSONRPC_APP_ERROR, message)
                .await
        }
    };
    report_send("doc upload", result);
}

pub(super) async fn scm_tool_health(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    use engine::tool_health::ToolStatus;

    let snap = shared.tool_health.snapshot();
    let total_calls: u64 = snap.tools.iter().map(|r| r.total_calls).sum();
    let count_status =
        |status: ToolStatus| snap.tools.iter().filter(|r| r.status == status).count();
    let result = serde_json::json!({
        "summary": {
            "tracked": snap.tools.len(),
            "healthy": count_status(ToolStatus::Healthy),
            "degraded": count_status(ToolStatus::Degraded),
            "disabled": count_status(ToolStatus::Disabled),
            "total_calls": total_calls,
        },
        "thresholds": {
            "degrade": snap.degrade_threshold,
            "disable": snap.disable_threshold,
            "recovery_minutes": snap.recovery_minutes,
        },
        "tools": snap.tools,
    });
    let mut conn_guard = writer.lock().await;
    report_send("tool health", conn_guard.send_response(id, result).await);
}

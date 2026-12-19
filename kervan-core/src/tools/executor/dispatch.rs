//! Batch dispatch: concurrent/sequential scheduling and telemetry.

use serde_json::Value;
use std::sync::Arc;

use crate::tools::execution_result::ToolExecutionResult;
use crate::tools::trait_def::*;

use super::lookup::{find_tool, ToolMap};

use super::direct::execute_tool;
use super::permission::execute_tool_with_permission;
use super::{PermissionChannels, ToolUseRequest};

/// Execute a single tool via the gated path when permission channels are
/// available, otherwise the direct fail-closed path, measuring duration (#799).
pub(super) async fn dispatch_tool_measured(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    progress: &dyn ProgressSender,
    permission: Option<&PermissionChannels>,
    tool_health: Option<&std::sync::Arc<crate::engine::tool_health::ToolHealthTracker>>,
) -> crate::tools::executor_telemetry::MeasuredToolExecution {
    let started = std::time::Instant::now();
    if let Some(th) = tool_health {
        if !th.is_available(tool.name()) {
            crate::log_lifecycle!(warn, "[tool-health] '{}' blocked (disabled)", tool.name());
            let res = ToolExecutionResult::blocked(
                request.id.clone(),
                tool.name().to_string(),
                Value::String(format!(
                    "🚫 Tool '{}' is temporarily disabled after repeated failures. Use an alternative tool or try again later.",
                    tool.name()
                )),
            );
            return crate::tools::executor_telemetry::classify(res, 0);
        }
    }
    let res = match permission {
        Some(p) => execute_tool_with_permission(tool, request, context, p, progress).await,
        None => execute_tool(tool, request, context, progress).await,
    };
    crate::tools::executor_telemetry::classify(res, started.elapsed().as_millis() as u64)
}

pub async fn execute_tools(
    tools: &[Arc<dyn Tool>],
    requests: &[ToolUseRequest],
    context: &ToolContext,
    progress: &dyn ProgressSender,
    permission: Option<&PermissionChannels>,
    tool_health: Option<&std::sync::Arc<crate::engine::tool_health::ToolHealthTracker>>,
) -> Vec<ToolExecutionResult> {
    execute_tools_measured(tools, requests, context, progress, permission, tool_health)
        .await
        .into_iter()
        .map(|m| m.result)
        .collect()
}

/// Execute multiple tools and return measured results for telemetry (#799).
pub async fn execute_tools_measured(
    tools: &[Arc<dyn Tool>],
    requests: &[ToolUseRequest],
    context: &ToolContext,
    progress: &dyn ProgressSender,
    permission: Option<&PermissionChannels>,
    tool_health: Option<&std::sync::Arc<crate::engine::tool_health::ToolHealthTracker>>,
) -> Vec<crate::tools::executor_telemetry::MeasuredToolExecution> {
    if requests.is_empty() {
        return vec![];
    }
    let total = requests.len();
    let mut concurrent: Vec<(usize, &ToolUseRequest, &Arc<dyn Tool>)> = Vec::with_capacity(total);
    let mut sequential: Vec<(usize, &ToolUseRequest, &Arc<dyn Tool>)> = Vec::with_capacity(total);
    let mut not_found: Vec<(usize, &ToolUseRequest)> = Vec::with_capacity(total);
    let tool_map = (requests.len() > 1).then(|| ToolMap::new(tools));

    for (idx, req) in requests.iter().enumerate() {
        let tool = match &tool_map {
            Some(map) => map.get(&req.name),
            None => find_tool(tools, &req.name),
        };
        match tool {
            Some(tool) if tool.is_concurrency_safe(&req.input) => concurrent.push((idx, req, tool)),
            Some(tool) => sequential.push((idx, req, tool)),
            None => not_found.push((idx, req)),
        }
    }

    let mut results: Vec<Option<crate::tools::executor_telemetry::MeasuredToolExecution>> =
        vec![None; total];
    if !concurrent.is_empty() {
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(
            crate::config::max_parallel_tools(),
        ));
        let futures: Vec<_> = concurrent
            .iter()
            .map(|(idx, req, tool)| {
                let permit = std::sync::Arc::clone(&semaphore).acquire_owned();
                async move {
                    let _permit = permit.await.ok();
                    (
                        idx,
                        dispatch_tool_measured(
                            tool.as_ref(),
                            req,
                            context,
                            progress,
                            permission,
                            tool_health,
                        )
                        .await,
                    )
                }
            })
            .collect();
        for (idx, result) in futures::future::join_all(futures).await {
            results[*idx] = Some(result);
        }
    }
    for (idx, req, tool) in &sequential {
        let result = dispatch_tool_measured(
            tool.as_ref(),
            req,
            context,
            progress,
            permission,
            tool_health,
        )
        .await;
        results[*idx] = Some(result);
    }
    for (idx, req) in &not_found {
        results[*idx] = Some(crate::tools::executor_telemetry::classify(
            ToolExecutionResult::normal(
                req.id.clone(),
                req.name.clone(),
                Value::String(format!("Tool '{}' not found", req.name)),
                true,
            ),
            0,
        ));
    }
    results
        .into_iter()
        .enumerate()
        .map(|(idx, res)| {
            res.unwrap_or_else(|| {
                let req = &requests[idx];
                crate::tools::executor_telemetry::classify(
                    ToolExecutionResult::normal(
                        req.id.clone(),
                        req.name.clone(),
                        Value::String("Internal error: tool execution slot not filled".into()),
                        true,
                    ),
                    0,
                )
            })
        })
        .collect()
}

//! Server-side slash-command dispatcher for the web gateway.
//!
//! The interceptor (`commands::dispatch`) owns the wire frames and `/quit`
//! close semantics; this module routes each registered command to its bridge
//! operation over the connection's IPC handle and control channel.

use crate::command_format::{
    format_clear, format_compact, format_export, format_git_commit, format_git_diff,
    format_git_status, format_model_switch, format_shutdown,
};
use crate::command_panels::dispatch_panel;
use crate::command_projects::dispatch_project;
use crate::commands::registry::CANONICAL_COMMANDS;
use crate::commands::session::StateUpdate;
use crate::commands::{DispatchInput, DispatchOutcome};
use crate::control_channel::ControlChannel;
use crate::ipc_stream::{IpcHandle, DEFAULT_TIMEOUT};
use serde_json::{json, Value};

pub(crate) async fn call(ipc: &IpcHandle, method: &str, params: Value) -> Result<Value, String> {
    ipc.request(method, params, Some(DEFAULT_TIMEOUT))
        .await
        .map_err(|error| error.to_string())
}

pub(crate) fn render(value: &Value) -> String {
    if let Some(items) = value.get("tools").and_then(Value::as_array) {
        let lines: Vec<String> = items
            .iter()
            .map(|item| {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("?");
                let desc = item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                format!("- `{name}` {desc}")
            })
            .collect();
        if !lines.is_empty() {
            return format!("### Tools ({})\n\n{}", lines.len(), lines.join("\n"));
        }
    }
    if let Some(items) = value.get("projects").and_then(Value::as_array) {
        let lines: Vec<String> = items
            .iter()
            .map(|item| {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("?");
                let path = item.get("path").and_then(Value::as_str).unwrap_or("");
                format!("- `{id}` {path}")
            })
            .collect();
        if !lines.is_empty() {
            return lines.join("\n");
        }
    }
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    format!("```json\n{pretty}\n```")
}

pub(crate) fn usage(text: &str) -> Result<DispatchOutcome, String> {
    Ok(DispatchOutcome {
        reply: Some(text.to_owned()),
        update: None,
    })
}

pub(crate) fn reply(text: impl Into<String>) -> Result<DispatchOutcome, String> {
    Ok(DispatchOutcome {
        reply: Some(text.into()),
        update: None,
    })
}

pub(crate) fn words(args: &str) -> Vec<&str> {
    args.split_whitespace().collect()
}

pub(crate) async fn switch_project(
    ipc: &IpcHandle,
    target: &str,
    update: Option<StateUpdate>,
) -> Result<DispatchOutcome, String> {
    let result = call(ipc, "projectsSwitch", json!({ "id_prefix": target })).await?;
    let session_id = result
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or(target)
        .to_owned();
    let project_id = result
        .get("project")
        .and_then(|project| project.get("id"))
        .and_then(Value::as_str)
        .or_else(|| result.get("project_id").and_then(Value::as_str))
        .unwrap_or(target)
        .to_owned();
    let update = update.unwrap_or(StateUpdate::SwitchProject {
        project_id: project_id.clone(),
        session_id: session_id.clone(),
    });
    Ok(DispatchOutcome {
        reply: Some(format!(
            "Switched project `{project_id}` (session `{session_id}`)"
        )),
        update: Some(update),
    })
}

/// Dispatch one registered slash command. User-facing misuse is a reply, not
/// an error; only an IPC failure bubbles up as `Err` for the interceptor.
pub async fn dispatch(
    ipc: &IpcHandle,
    control: &ControlChannel,
    input: &DispatchInput,
) -> Result<DispatchOutcome, String> {
    if let Some(result) =
        dispatch_project(ipc, &input.command, input.args.trim(), &input.session).await
    {
        return result;
    }
    if let Some(result) = dispatch_panel(ipc, &input.command, input.args.trim()).await {
        return result;
    }
    let args = input.args.trim();
    match input.command.as_str() {
        "/start" => reply("Welcome to Kervan.\n\nSend a message to chat, or type /help."),
        "/help" => reply(format!(
            "## Kervan commands\n\n{}",
            CANONICAL_COMMANDS.join(" · ")
        )),
        "/think" => reply("Extended thinking is automatic — describe what needs deep analysis."),
        "/status" => reply("**Status**\n\nGateway connected to the daemon."),
        "/quit" => reply("Disconnected gateway (daemon stays running)."),
        "/compact" => {
            let result = call(ipc, "compact", Value::Null).await?;
            reply(format_compact(&result))
        }
        "/clear" => {
            let result = call(ipc, "clearSession", Value::Null).await?;
            reply(format_clear(&result))
        }
        "/abort" => {
            control
                .request("abort", Value::Null)
                .await
                .map_err(|error| error.to_string())?;
            reply("Current task aborted.")
        }
        "/model" => {
            if args.is_empty() {
                return usage("Usage: `/model <model-name>`");
            }
            let result = call(ipc, "switchModel", json!({ "model": args })).await?;
            reply(format_model_switch(&result, args))
        }
        "/history" => {
            let count = args.parse::<u64>().unwrap_or(10).clamp(1, 1000);
            let result = call(ipc, "talkTail", json!({ "count": count })).await?;
            reply(render(&result))
        }
        "/search" => {
            if args.is_empty() {
                return usage("Usage: `/search <query>`");
            }
            let result = call(ipc, "searchHistory", json!({ "query": args })).await?;
            reply(render(&result))
        }
        "/find" => {
            if args.is_empty() {
                return usage("Usage: `/find <query>`");
            }
            let result = call(
                ipc,
                "unifiedSearch",
                json!({ "query": args, "scope": "all", "limit": 5 }),
            )
            .await?;
            reply(render(&result))
        }
        "/export" => {
            let params = if args.is_empty() {
                json!({})
            } else {
                json!({ "output_path": args })
            };
            let result = call(ipc, "export", params).await?;
            reply(format_export(&result))
        }
        "/git" => reply(format_git_status(
            &call(ipc, "gitStatus", Value::Null).await?,
        )),
        "/diff" => reply(format_git_diff(&call(ipc, "gitDiff", Value::Null).await?)),
        "/commit" => {
            if args.is_empty() {
                return usage("Usage: `/commit <message>`");
            }
            reply(format_git_commit(
                &call(ipc, "gitCommit", json!({ "message": args })).await?,
            ))
        }
        "/shutdown" => reply(format_shutdown(&call(ipc, "shutdown", Value::Null).await?)),
        _ => Ok(DispatchOutcome::default()),
    }
}

#[cfg(test)]
#[path = "command_dispatch_tests.rs"]
mod tests;

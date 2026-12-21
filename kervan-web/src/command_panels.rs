//! Panel, task, catalog, config and trust slash-command handlers.

use crate::command_dispatch::{call, render, reply, usage, words};
use crate::commands::DispatchOutcome;
use crate::ipc_stream::IpcHandle;
use serde_json::{json, Value};

pub(crate) async fn dispatch_panel(
    ipc: &IpcHandle,
    command: &str,
    args: &str,
) -> Option<Result<DispatchOutcome, String>> {
    Some(match command {
        "/tools" => list(ipc, "listTools").await,
        "/skills" => list(ipc, "listSkills").await,
        "/plugins" => list(ipc, "listPlugins").await,
        "/health" => list(ipc, "toolHealth").await,
        "/mcp" => mcp(ipc, args).await,
        "/tasks" => list(ipc, "taskList").await,
        "/task" => task(ipc, args).await,
        "/task_stop" => task_stop(ipc, args).await,
        "/cron" => list(ipc, "cronList").await,
        "/wake" => list(ipc, "wakeList").await,
        "/memory" => list(ipc, "memoryList").await,
        "/evolution" => list(ipc, "evolution.stats").await,
        "/rate" => rate(ipc, args).await,
        "/team" => list(ipc, "teamList").await,
        "/spec" => list(ipc, "specList").await,
        "/mesh" => list(ipc, "meshStatus").await,
        "/catalog" => catalog(ipc, args).await,
        "/session" | "/sessions" => list(ipc, "sessionsList").await,
        "/config" => config(ipc, args).await,
        "/trust" => trust(ipc, args).await,
        _ => return None,
    })
}

async fn list(ipc: &IpcHandle, method: &str) -> Result<DispatchOutcome, String> {
    reply(render(&call(ipc, method, Value::Null).await?))
}

async fn mcp(ipc: &IpcHandle, args: &str) -> Result<DispatchOutcome, String> {
    let parts = words(args);
    if parts
        .first()
        .is_some_and(|part| part.eq_ignore_ascii_case("refresh"))
    {
        let params = parts
            .get(1)
            .map(|server| json!({ "server": server }))
            .unwrap_or_else(|| json!({}));
        reply(render(&call(ipc, "mcpRefresh", params).await?))
    } else {
        reply(render(&call(ipc, "listMcpServers", Value::Null).await?))
    }
}

async fn task(ipc: &IpcHandle, args: &str) -> Result<DispatchOutcome, String> {
    let parts = words(args);
    if parts
        .first()
        .is_some_and(|part| part.eq_ignore_ascii_case("stop"))
    {
        let Some(id) = parts.get(1) else {
            return usage("Usage: `/task stop <task_id>`");
        };
        return reply(render(
            &call(ipc, "taskStop", json!({ "task_id": id })).await?,
        ));
    }
    reply(render(&call(ipc, "taskList", Value::Null).await?))
}

async fn task_stop(ipc: &IpcHandle, args: &str) -> Result<DispatchOutcome, String> {
    let Some(id) = words(args).first().map(|value| (*value).to_owned()) else {
        return usage("Usage: `/task_stop <task_id>`");
    };
    reply(render(
        &call(ipc, "taskStop", json!({ "task_id": id })).await?,
    ))
}

async fn rate(ipc: &IpcHandle, args: &str) -> Result<DispatchOutcome, String> {
    if args.is_empty() {
        return usage("Usage: `/rate <rating>`");
    }
    reply(render(
        &call(ipc, "evolution.rateTrajectory", json!({ "rating": args })).await?,
    ))
}

async fn catalog(ipc: &IpcHandle, args: &str) -> Result<DispatchOutcome, String> {
    let parts = words(args);
    match parts
        .first()
        .map(|part| part.to_ascii_lowercase())
        .as_deref()
    {
        Some("status") | Some("freshness") => {
            let Some(target) = parts.get(1) else {
                return usage("Usage: `/catalog status <urn_or_path>`");
            };
            reply(render(
                &call(ipc, "catalogFreshness", json!({ "urn_or_path": target })).await?,
            ))
        }
        Some("inspect") | Some("get") => {
            let Some(target) = parts.get(1) else {
                return usage("Usage: `/catalog inspect <urn_or_path>`");
            };
            reply(render(
                &call(ipc, "catalogGet", json!({ "urn_or_path": target })).await?,
            ))
        }
        Some("history") => {
            let Some(target) = parts.get(1) else {
                return usage("Usage: `/catalog history <urn_or_path>`");
            };
            reply(render(
                &call(
                    ipc,
                    "catalogHistory",
                    json!({ "urn_or_path": target, "limit": 50 }),
                )
                .await?,
            ))
        }
        Some("why") => {
            let Some(target) = parts.get(1) else {
                return usage("Usage: `/catalog why <urn_or_path>`");
            };
            reply(render(
                &call(ipc, "catalogWhy", json!({ "urn_or_path": target })).await?,
            ))
        }
        _ => reply(render(
            &call(ipc, "catalogList", json!({ "limit": 50 })).await?,
        )),
    }
}

async fn config(ipc: &IpcHandle, args: &str) -> Result<DispatchOutcome, String> {
    let parts = words(args);
    match parts
        .first()
        .map(|part| part.to_ascii_lowercase())
        .as_deref()
    {
        Some("model") => reply(render(&call(ipc, "config.model", Value::Null).await?)),
        Some("reload") => reply(render(&call(ipc, "config.reload", Value::Null).await?)),
        _ => reply(render(&call(ipc, "config.show", Value::Null).await?)),
    }
}

async fn trust(ipc: &IpcHandle, args: &str) -> Result<DispatchOutcome, String> {
    let parts = words(args);
    match parts
        .first()
        .map(|part| part.to_ascii_lowercase())
        .as_deref()
    {
        Some("add") => {
            let Some(path) = parts.get(1) else {
                return usage("Usage: `/trust add <path> [--scope full|read-only]`");
            };
            let scope = parts
                .windows(2)
                .find(|pair| pair[0] == "--scope")
                .and_then(|pair| pair.get(1))
                .copied()
                .filter(|scope| matches!(*scope, "full" | "read-only"))
                .unwrap_or("full");
            reply(render(
                &call(
                    ipc,
                    "trust.add",
                    json!({ "path": path, "scope": scope, "via": "gateway" }),
                )
                .await?,
            ))
        }
        Some("revoke") => {
            let Some(target) = parts.get(1) else {
                return usage("Usage: `/trust revoke <path|sha256>`");
            };
            reply(render(
                &call(ipc, "trust.revoke", json!({ "target": target })).await?,
            ))
        }
        _ => reply(render(&call(ipc, "trust.list", Value::Null).await?)),
    }
}

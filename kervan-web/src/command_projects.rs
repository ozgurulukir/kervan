//! `/projects`, `/project`, `/home` and `/back` navigation command handlers.

use crate::command_dispatch::{call, render, reply, switch_project, usage, words};
use crate::command_format::format_home_switch;
use crate::commands::session::{SessionView, StateUpdate};
use crate::commands::DispatchOutcome;
use crate::ipc_stream::IpcHandle;
use serde_json::json;

pub(crate) async fn dispatch_project(
    ipc: &IpcHandle,
    command: &str,
    args: &str,
    state: &SessionView,
) -> Option<Result<DispatchOutcome, String>> {
    match command {
        "/projects" | "/project" => Some(projects(ipc, args, state).await),
        "/home" => Some(home(ipc, state).await),
        "/back" => Some(back(ipc, state).await),
        _ => None,
    }
}

async fn projects(
    ipc: &IpcHandle,
    args: &str,
    state: &SessionView,
) -> Result<DispatchOutcome, String> {
    let parts = words(args);
    let sub = parts.first().map(|part| part.to_ascii_lowercase());
    match sub.as_deref() {
        None | Some("list") => reply(render(
            &call(ipc, "projectsList", serde_json::Value::Null).await?,
        )),
        Some("status") => {
            let target = parts
                .get(1)
                .map(|value| (*value).to_owned())
                .or_else(|| state.last_project_id.clone())
                .or_else(|| {
                    (state.current_session_id != "home").then(|| state.current_session_id.clone())
                });
            let Some(target) = target else {
                return usage("Usage: `/project status <id|index>`");
            };
            reply(render(
                &call(ipc, "projectsStatus", json!({ "id_prefix": target })).await?,
            ))
        }
        Some("new") => {
            let Some(path) = parts.get(1) else {
                return usage("Usage: `/project new <cwd> [description]`");
            };
            let mut params = json!({ "cwd": path });
            if parts.len() > 2 {
                params["description"] = json!(parts[2..].join(" "));
            }
            reply(render(&call(ipc, "projectsNew", params).await?))
        }
        Some("desc") => {
            let (Some(id), true) = (parts.get(1), parts.len() >= 3) else {
                return usage("Usage: `/projects desc <id> <description>`");
            };
            reply(render(
                &call(
                    ipc,
                    "projectsUpdateDesc",
                    json!({ "id_prefix": id, "description": parts[2..].join(" ") }),
                )
                .await?,
            ))
        }
        Some("remove") | Some("rm") => {
            let Some(id) = parts.get(1) else {
                return usage("Usage: `/projects remove <id>`");
            };
            reply(render(
                &call(ipc, "projectsRemove", json!({ "id_prefix": id })).await?,
            ))
        }
        Some("focus") => {
            let Some(target) = parts.get(1) else {
                return usage("Usage: `/project focus <id|index>`");
            };
            switch_project(ipc, target, None).await
        }
        Some(target) => switch_project(ipc, target, None).await,
    }
}

async fn home(ipc: &IpcHandle, state: &SessionView) -> Result<DispatchOutcome, String> {
    if state.current_session_id == "home" {
        return reply("Already at Home HQ");
    }
    let result = call(ipc, "projectsSwitch", json!({ "id_prefix": "home" })).await?;
    Ok(DispatchOutcome {
        reply: Some(format_home_switch(&result)),
        update: Some(StateUpdate::Home {
            previous_session: state.current_session_id.clone(),
        }),
    })
}

async fn back(ipc: &IpcHandle, state: &SessionView) -> Result<DispatchOutcome, String> {
    let target = state
        .last_project_id
        .clone()
        .or_else(|| state.last_project_session.clone());
    let Some(target) = target.filter(|target| target != "home") else {
        return reply("No previous project session. Use `/projects list`.");
    };
    switch_project(ipc, &target, None).await
}

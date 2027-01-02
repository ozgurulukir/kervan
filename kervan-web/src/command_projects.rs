//! `/projects`, `/project`, `/home` and `/back` navigation command handlers.

use crate::command_dispatch::{call, render, reply, switch_project, usage, words};
use crate::command_format::format_home_switch;
use crate::commands::session::{SessionView, StateUpdate};
use crate::commands::DispatchOutcome;
use crate::ipc_stream::IpcHandle;
use serde_json::{json, Value};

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
        Some("new") => new_project(ipc, &parts).await,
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

/// `--trust`/`--scope` for `/projects new` (#868): the browser has no shell to
/// run `kervan trust add`, so the command carries the grant with it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NewProjectArgs {
    cwd: String,
    description: Option<String>,
    trust: bool,
    scope: Option<&'static str>,
}

const NEW_USAGE: &str =
    "Usage: `/projects new <path> [description] [--trust] [--scope full|read-only]`";

/// Parse the tokens *after* the `new` subcommand. Flags are
/// position-independent: the first positional is the path, the rest join into
/// the description (matching the TS bridge,
/// `ts-ipc/gateway/commands/projectsMutations.ts`).
fn parse_new_project(tokens: &[&str]) -> Result<NewProjectArgs, String> {
    let mut trust = false;
    let mut scope: Option<&'static str> = None;
    let mut positional: Vec<&str> = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        if token == "--trust" {
            trust = true;
            index += 1;
            continue;
        }
        if token == "--scope" {
            scope = Some(parse_scope(tokens.get(index + 1).copied().unwrap_or(""))?);
            index += 2;
            continue;
        }
        if let Some(value) = token.strip_prefix("--scope=") {
            scope = Some(parse_scope(value)?);
            index += 1;
            continue;
        }
        positional.push(token);
        index += 1;
    }
    let Some(cwd) = positional.first().copied() else {
        return Err(NEW_USAGE.to_owned());
    };
    let rest = &positional[1..];
    let description = (!rest.is_empty()).then(|| rest.join(" "));
    Ok(NewProjectArgs {
        cwd: cwd.to_owned(),
        description,
        trust,
        scope,
    })
}

fn parse_scope(value: &str) -> Result<&'static str, String> {
    match value {
        "full" => Ok("full"),
        "read-only" => Ok("read-only"),
        other => Err(format!(
            "Invalid scope `{other}` (expected `full` or `read-only`).\n\n{NEW_USAGE}"
        )),
    }
}

/// `trust.add` resolves relative paths against the daemon cwd while
/// `projectsNew` resolves them against the session cwd, so a combined grant
/// requires an absolute target (#868).
fn is_absolute_target(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

/// Best-effort rollback of the grant this command wrote, folding the outcome
/// into the operator-facing message instead of swallowing either failure.
async fn roll_back_grant(ipc: &IpcHandle, sha: Option<String>, message: String) -> String {
    let Some(sha) = sha else {
        return message;
    };
    match call(ipc, "trust.revoke", json!({ "target": sha })).await {
        Ok(_) => format!("{message} — the trust entry was rolled back."),
        Err(error) => format!(
            "{message} — cleanup of the trust grant also failed ({error}); \
             check `/trust list` and remove it with `/trust revoke {sha}` if it survived."
        ),
    }
}

async fn new_project(ipc: &IpcHandle, parts: &[&str]) -> Result<DispatchOutcome, String> {
    let args = match parse_new_project(parts.get(1..).unwrap_or(&[])) {
        Ok(args) => args,
        Err(message) => return reply(message),
    };
    if args.trust && !is_absolute_target(&args.cwd) {
        return reply(format!(
            "Absolute path required: use an absolute path with `--trust` so the grant and the \
             project resolve to the same workspace.\n\n{NEW_USAGE}"
        ));
    }
    let mut target = args.cwd.clone();
    let mut granted_sha: Option<String> = None;
    if args.trust {
        let granted = match call(
            ipc,
            "trust.add",
            json!({
                "path": args.cwd,
                "scope": args.scope.unwrap_or("read-only"),
                "via": "gateway",
            }),
        )
        .await
        {
            Ok(value) => value,
            Err(error) => return Err(format!("Could not trust workspace: {error}")),
        };
        let sha = granted
            .pointer("/entry/path_sha256")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(warning) = granted.get("warning").and_then(Value::as_str) {
            // A warning means the canonical path does not exist, so the entry
            // can never match: roll it back instead of leaving a dangling grant.
            return Err(
                roll_back_grant(ipc, sha, format!("Workspace not trusted: {warning}")).await,
            );
        }
        granted_sha = sha;
        if let Some(canonical) = granted
            .pointer("/entry/canonical_path")
            .and_then(Value::as_str)
        {
            target = canonical.to_owned();
        }
    }
    let mut params = json!({ "cwd": target });
    if let Some(description) = &args.description {
        params["description"] = json!(description);
    }
    let created = match call(ipc, "projectsNew", params).await {
        Ok(value) => value,
        Err(error) => {
            let message = format!("Could not create project: {error}");
            return Err(roll_back_grant(ipc, granted_sha, message).await);
        }
    };
    let project_id = created
        .pointer("/project/id")
        .and_then(Value::as_str)
        .or_else(|| created.get("project_id").and_then(Value::as_str))
        .unwrap_or("(unknown)")
        .to_owned();
    let session_id = created
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let session_label = session_id.clone().unwrap_or_else(|| "(unknown)".to_owned());
    let update = session_id.map(|session_id| StateUpdate::SwitchProject {
        project_id: project_id.clone(),
        session_id,
    });
    Ok(DispatchOutcome {
        reply: Some(format!(
            "📁 **Project created & switched**\n\nProject ID: `{project_id}`\nSession: `{session_label}`"
        )),
        update,
    })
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

#[cfg(test)]
#[path = "command_projects_tests.rs"]
mod tests;

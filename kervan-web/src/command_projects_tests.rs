//! Hermetic tests for the web gateway's `/projects new` (#868 `--trust` parity
//! with `ts-ipc/gateway/commands/projectsMutations.ts`). A throwaway local
//! socket stands in for the daemon: the fake answers the RPCs in arrival order
//! and records every `(method, params)` it saw.

use std::path::{Path, PathBuf};

use kervan_core::ipc::protocol::JsonRpcMessage;
use kervan_core::ipc::server::IpcConnection;
use serde_json::{json, Value};

use super::{dispatch_project, parse_new_project, NewProjectArgs};
use crate::commands::session::{SessionView, StateUpdate};
use crate::ipc_stream::IpcSession;

fn view() -> SessionView {
    SessionView {
        last_project_session: None,
        last_project_id: None,
        current_session_id: "home".to_owned(),
    }
}

/// One fake-daemon connection: answers each request through `reply`, recording
/// `(method, params)` in arrival order. The server task ends when the client
/// hangs up, and resolves to the recorded calls.
async fn fake_daemon(
    socket: &Path,
    reply: impl Fn(&str, &Value) -> (Option<Value>, Option<String>) + Send + 'static,
) -> (IpcSession, tokio::task::JoinHandle<Vec<(String, Value)>>) {
    let listener = kervan_core::platform::ipc::bind(socket).unwrap();
    let server = tokio::spawn(async move {
        let stream = kervan_core::platform::ipc::accept(&listener).await.unwrap();
        let mut conn = IpcConnection::from_stream(stream);
        let mut seen: Vec<(String, Value)> = Vec::new();
        while let Ok(JsonRpcMessage::Request(request)) = conn.recv_message().await {
            seen.push((request.method.clone(), request.params.clone()));
            let (result, error) = reply(&request.method, &request.params);
            let sent = match (result, error) {
                (Some(result), _) => conn.send_response(request.id, result).await,
                (None, Some(message)) => conn.send_error(Some(request.id), -32000, message).await,
                (None, None) => break,
            };
            if sent.is_err() {
                break;
            }
        }
        seen
    });
    let session = IpcSession::connect(socket).await.unwrap();
    (session, server)
}

fn methods(seen: &[(String, Value)]) -> Vec<&str> {
    seen.iter().map(|(method, _)| method.as_str()).collect()
}

#[test]
fn parse_reads_trust_and_scope_in_any_order() {
    let args = parse_new_project(&["/abs/ws", "--scope", "full", "--trust"]).expect("parses");
    assert_eq!(
        args,
        NewProjectArgs {
            cwd: "/abs/ws".to_owned(),
            description: None,
            trust: true,
            scope: Some("full"),
        }
    );
}

#[test]
fn parse_supports_the_equals_scope_form_and_joins_the_description() {
    let args =
        parse_new_project(&["/abs/ws", "my", "project", "--scope=read-only"]).expect("parses");
    assert_eq!(args.cwd, "/abs/ws");
    assert_eq!(args.description.as_deref(), Some("my project"));
    assert_eq!(args.scope, Some("read-only"));
    assert!(!args.trust, "no --trust flag, no grant");
}

#[test]
fn parse_rejects_a_missing_path_and_an_unknown_scope() {
    let missing = parse_new_project(&["--trust"]).unwrap_err();
    assert!(missing.contains("Usage:"), "{missing}");
    let bad_scope = parse_new_project(&["/abs/ws", "--scope", "everything"]).unwrap_err();
    assert!(bad_scope.contains("Invalid scope"), "{bad_scope}");
}

#[tokio::test]
async fn trust_then_create_runs_in_order_and_switches_session() {
    let dir = tempfile::tempdir().unwrap();
    let socket: PathBuf = dir.path().join("kervan-web-projects-new.sock");
    let (session, server) = fake_daemon(&socket, |method, _params| match method {
        "trust.add" => (
            Some(json!({ "entry": {
                "canonical_path": "/abs/ws",
                "path_sha256": "sha-1",
                "scope": "full"
            } })),
            None,
        ),
        "projectsNew" => (
            Some(json!({ "project": { "id": "p1" }, "session_id": "p1" })),
            None,
        ),
        other => (None, Some(format!("unexpected method {other}"))),
    })
    .await;
    let handle = session.handle();
    let args = "new /abs/ws --trust --scope full";
    let outcome = dispatch_project(&handle, "/projects", args, &view())
        .await
        .expect("handled")
        .expect("succeeds");
    let reply = outcome.reply.unwrap_or_default();
    assert!(reply.contains("p1"), "{reply}");
    assert_eq!(
        outcome.update,
        Some(StateUpdate::SwitchProject {
            project_id: "p1".to_owned(),
            session_id: "p1".to_owned(),
        })
    );
    drop(session);
    let seen = server.await.unwrap();
    assert_eq!(methods(&seen), ["trust.add", "projectsNew"]);
    assert_eq!(seen[0].1["path"], "/abs/ws");
    assert_eq!(seen[0].1["scope"], "full");
    assert_eq!(seen[0].1["via"], "gateway");
    assert_eq!(seen[1].1["cwd"], "/abs/ws");
    assert!(
        seen[1].1.get("description").is_none(),
        "the flags must never leak into the description: {}",
        seen[1].1
    );
}

#[tokio::test]
async fn a_plain_create_never_touches_trust() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan-web-projects-new-plain.sock");
    let (session, server) = fake_daemon(&socket, |method, _params| match method {
        "projectsNew" => (
            Some(json!({ "project": { "id": "p2" }, "session_id": "p2" })),
            None,
        ),
        other => (None, Some(format!("unexpected method {other}"))),
    })
    .await;
    let handle = session.handle();
    let outcome = dispatch_project(&handle, "/projects", "new /abs/ws a note", &view())
        .await
        .expect("handled")
        .expect("succeeds");
    assert!(outcome.reply.unwrap_or_default().contains("p2"));
    drop(session);
    let seen = server.await.unwrap();
    assert_eq!(methods(&seen), ["projectsNew"]);
    assert_eq!(seen[0].1["cwd"], "/abs/ws");
    assert_eq!(seen[0].1["description"], "a note");
}

#[tokio::test]
async fn a_failed_create_revokes_the_grant_it_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan-web-projects-new-rollback.sock");
    let (session, server) = fake_daemon(&socket, |method, _params| match method {
        "trust.add" => (
            Some(json!({ "entry": {
                "canonical_path": "/abs/ws",
                "path_sha256": "sha-2"
            } })),
            None,
        ),
        "projectsNew" => (None, Some("workspace trust gate: refusing".to_owned())),
        "trust.revoke" => (Some(json!({ "revoked": true })), None),
        other => (None, Some(format!("unexpected method {other}"))),
    })
    .await;
    let handle = session.handle();
    let error = dispatch_project(&handle, "/projects", "new /abs/ws --trust", &view())
        .await
        .expect("handled")
        .expect_err("create refused");
    assert!(error.contains("rolled back"), "{error}");
    drop(session);
    let seen = server.await.unwrap();
    assert_eq!(methods(&seen), ["trust.add", "projectsNew", "trust.revoke"]);
    assert_eq!(
        seen[0].1["scope"], "read-only",
        "a bare --trust defaults to least privilege"
    );
    assert_eq!(seen[2].1["target"], "sha-2");
}

#[tokio::test]
async fn a_trust_warning_rolls_the_entry_back_without_creating() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan-web-projects-new-warning.sock");
    let (session, server) = fake_daemon(&socket, |method, _params| match method {
        "trust.add" => (
            Some(json!({
                "entry": { "path_sha256": "sha-3" },
                "warning": "workspace path does not exist"
            })),
            None,
        ),
        "trust.revoke" => (Some(json!({ "revoked": true })), None),
        other => (None, Some(format!("unexpected method {other}"))),
    })
    .await;
    let handle = session.handle();
    let error = dispatch_project(&handle, "/projects", "new /abs/ws --trust", &view())
        .await
        .expect("handled")
        .expect_err("warned grant is not trusted");
    assert!(error.contains("Workspace not trusted"), "{error}");
    assert!(error.contains("rolled back"), "{error}");
    drop(session);
    let seen = server.await.unwrap();
    assert_eq!(
        methods(&seen),
        ["trust.add", "trust.revoke"],
        "a dangling grant must be revoked and no project created"
    );
    assert_eq!(seen[1].1["target"], "sha-3");
}

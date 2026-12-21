//! Hermetic tests for the pre-LLM slash-command interceptor. No daemon, socket
//! or state root is touched: everything is an injected in-memory seam.

use super::{handle_slash_command, is_slash_command, DispatchInput, DispatchOutcome, SlashContext};
use crate::commands::session::{GatewaySessionState, StateUpdate};
use crate::ws_reject::{CLOSE_QUIT, QUIT_REASON};
use serde_json::Value;
use std::future::Future;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Frames(Arc<Mutex<Vec<Value>>>);

impl Frames {
    fn record(&self, text: &str) {
        let frame: Value = serde_json::from_str(text).expect("frames are JSON");
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(frame);
    }

    fn all(&self) -> Vec<Value> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

type Closes = Arc<Mutex<Vec<(u16, String)>>>;

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    command: String,
    args: String,
    current_session_id: String,
    is_private_chat: bool,
}

async fn run<D, Fut>(
    prompt: &str,
    state: &mut GatewaySessionState,
    dispatch: D,
) -> (bool, Frames, Closes)
where
    D: FnOnce(DispatchInput) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome, String>>,
{
    let frames = Frames::default();
    let sink = frames.clone();
    let closes: Closes = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&closes);
    let handled = handle_slash_command(
        SlashContext {
            prompt,
            session_id: "web",
            session_state: state,
            is_private_chat: true,
        },
        dispatch,
        |text| sink.record(text),
        |code, reason| {
            log.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((code, reason.to_owned()));
        },
    )
    .await;
    (handled, frames, closes)
}

#[test]
fn is_slash_command_detects_slash_commands_only() {
    for text in [
        "/mesh status",
        "/find test",
        "  /catalog decisions  ",
        "/team list",
    ] {
        assert!(is_slash_command(text), "{text}");
    }
    for text in ["hello world", "", "  "] {
        assert!(!is_slash_command(text), "{text}");
    }
}

#[tokio::test]
async fn registered_command_streams_three_frames_without_reaching_the_model() {
    let mut state = GatewaySessionState::new("web");
    let called = Arc::new(Mutex::new(false));
    let flag = Arc::clone(&called);
    let (handled, frames, closes) = run("  /mesh status  ", &mut state, |input| {
        let flag = Arc::clone(&flag);
        async move {
            *flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
            assert_eq!(input.command, "/mesh");
            assert_eq!(input.args, "status");
            Ok(DispatchOutcome {
                reply: Some("Fleet Mesh Topology Status: web-node".to_owned()),
                update: None,
            })
        }
    })
    .await;

    assert!(handled);
    assert!(*called.lock().unwrap_or_else(|e| e.into_inner()));
    let sent = frames.all();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0]["type"], "stream");
    assert_eq!(sent[0]["data"]["type"], "assistant_chunk");
    assert!(sent[0]["data"]["content"]
        .as_str()
        .unwrap()
        .contains("web-node"));
    assert_eq!(sent[1]["data"]["type"], "result");
    assert_eq!(sent[1]["data"]["total_tokens"], 0);
    assert_eq!(sent[2]["type"], "submitDone");
    assert_eq!(sent[2]["data"]["success"], true);
    assert!(closes.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
}

#[tokio::test]
async fn unknown_command_shows_a_notice_and_never_dispatches() {
    let mut state = GatewaySessionState::default();
    let (handled, frames, _) = run("/unknown_command_foo bar", &mut state, |_| async {
        panic!("unknown commands must never reach the bridge")
    })
    .await;

    assert!(handled);
    let sent = frames.all();
    assert_eq!(sent.len(), 3);
    let content = sent[0]["data"]["content"].as_str().unwrap();
    assert!(content.contains("Unknown command"));
    assert!(content.contains("/unknown_command_foo"));
    assert!(content.contains("/help"));
    assert_eq!(sent[2]["data"]["success"], false);
}

#[tokio::test]
async fn quit_closes_with_the_code_and_reason_the_client_classifies_on() {
    let mut state = GatewaySessionState::default();
    let (handled, frames, closes) = run("/quit", &mut state, |_| async {
        Ok(DispatchOutcome::default())
    })
    .await;

    assert!(handled);
    assert_eq!(frames.all().len(), 3);
    assert_eq!(
        *closes.lock().unwrap_or_else(|e| e.into_inner()),
        vec![(CLOSE_QUIT, QUIT_REASON.to_owned())]
    );
    assert_eq!(CLOSE_QUIT, 1000);
    assert_eq!(QUIT_REASON, "Quit requested");
}

#[tokio::test]
async fn dispatch_failure_streams_an_error_notice_and_unsuccessful_done() {
    let mut state = GatewaySessionState::default();
    let (handled, frames, _) = run("/config reload", &mut state, |_| async {
        Err("daemon unavailable".to_owned())
    })
    .await;

    assert!(handled);
    let sent = frames.all();
    assert!(sent[0]["data"]["content"]
        .as_str()
        .unwrap()
        .contains("Command error"));
    assert_eq!(sent[2]["data"]["success"], false);
}

#[tokio::test]
async fn ordinary_prompts_are_left_for_the_model() {
    let mut state = GatewaySessionState::default();
    let (handled, frames, closes) = run("Can you explain this code?", &mut state, |_| async {
        panic!("ordinary prompts must not reach the bridge")
    })
    .await;

    assert!(!handled);
    assert!(frames.all().is_empty());
    assert!(closes.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
}

#[tokio::test]
async fn navigation_state_survives_across_separate_dispatches() {
    let mut state = GatewaySessionState::new("web");
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::new(Mutex::new(Vec::new()));

    let first = Arc::clone(&seen);
    let (handled, _, _) = run("/projects p1", &mut state, |input: DispatchInput| {
        let seen = Arc::clone(&first);
        async move {
            seen.lock().unwrap_or_else(|e| e.into_inner()).push(Seen {
                command: input.command,
                args: input.args,
                current_session_id: input.session.current_session_id,
                is_private_chat: input.is_private_chat,
            });
            Ok(DispatchOutcome {
                reply: None,
                update: Some(StateUpdate::SwitchProject {
                    project_id: "p1".to_owned(),
                    session_id: "cwd-p1".to_owned(),
                }),
            })
        }
    })
    .await;
    assert!(handled);

    let second = Arc::clone(&seen);
    let (handled, _, _) = run("/back", &mut state, |input: DispatchInput| {
        let seen = Arc::clone(&second);
        async move {
            seen.lock().unwrap_or_else(|e| e.into_inner()).push(Seen {
                command: input.command,
                args: input.args,
                current_session_id: input.session.current_session_id,
                is_private_chat: input.is_private_chat,
            });
            Ok(DispatchOutcome {
                reply: Some("back".to_owned()),
                update: Some(StateUpdate::SwitchProject {
                    project_id: "p1".to_owned(),
                    session_id: "cwd-p1".to_owned(),
                }),
            })
        }
    })
    .await;
    assert!(handled);

    let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].command, "/projects");
    assert_eq!(seen[0].args, "p1");
    assert!(
        seen[0].is_private_chat,
        "a token-authenticated web session has DM standing"
    );
    assert_eq!(seen[1].command, "/back");
    assert_eq!(
        seen[1].current_session_id, "cwd-p1",
        "state survived the first dispatch"
    );
}

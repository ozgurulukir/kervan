//! Live `/ws` bridge tests against a hermetic fake daemon over a temp socket.
//! These drive the real compiled gateway child process end to end: init,
//! streamed turns, RPC/mailbox gates, SmartUI data/form, slash commands and
//! the trust-card grant.

#![cfg(unix)]

mod ws_bridge_support;

use serde_json::json;
use std::time::Duration;
use ws_bridge_support::{read_frame, read_text, send_text, TestEnv};

fn send(stream: &mut std::net::TcpStream, value: serde_json::Value) {
    send_text(stream, &value.to_string());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_daemon_bridge_streams_turns_and_gates_rpc() {
    let env = TestEnv::start().await;
    let mut ws = env.connect_ws();
    let init = read_text(&mut ws);
    assert!(init.contains("\"type\":\"init\""), "{init}");
    assert!(init.contains("\"session_id\":\"session-1\""), "{init}");
    assert!(init.contains("\"turn_outcome\":null"), "{init}");

    send(
        &mut ws,
        json!({"action":"rpc","method":"config.reload","params":{}}),
    );
    let rejected = read_text(&mut ws);
    assert!(rejected.contains("\"type\":\"rpcResult\""), "{rejected}");
    assert!(
        rejected.contains("\"error\":\"Unsupported rpc method\""),
        "{rejected}"
    );

    send(
        &mut ws,
        json!({"action":"rpc","method":"projectsList","params":{}}),
    );
    let allowed = read_text(&mut ws);
    assert!(allowed.contains("\"method\":\"projectsList\""), "{allowed}");
    assert!(allowed.contains("\"id\":\"p1\""), "{allowed}");
    assert!(!env.daemon.logs.saw_method("config.reload"));
    assert!(env.daemon.logs.saw_method("projectsList"));

    send(&mut ws, json!({"action":"mailbox","method":"mailbox.list"}));
    let mailbox = read_text(&mut ws);
    assert!(mailbox.contains("\"type\":\"mailboxResult\""), "{mailbox}");
    assert!(mailbox.contains("\"generatedAt\":7"), "{mailbox}");

    send(&mut ws, json!({"action":"submit","prompt":"hello bridge"}));
    let mut chunks = false;
    let mut terminal = false;
    let mut done = false;
    for _ in 0..3 {
        let frame = read_text(&mut ws);
        if frame.contains("\"type\":\"stream\"") && frame.contains("\"type\":\"assistant_chunk\"") {
            chunks = true;
            assert!(frame.contains("\"content\":\"hello bridge\""), "{frame}");
        }
        if frame.contains("\"type\":\"stream\"") && frame.contains("\"type\":\"result\"") {
            terminal = true;
        }
        if frame.contains("\"type\":\"submitDone\"") {
            done = true;
        }
    }
    assert!(chunks && terminal && done, "missing stream or done frame");

    send(&mut ws, json!({"action":"submit","prompt":"busy"}));
    let busy = read_text(&mut ws);
    assert!(busy.contains("\"type\":\"submitRejected\""), "{busy}");
    assert!(busy.contains("\"busy\":true"), "{busy}");
    assert!(busy.contains("\"code\":-32001"), "{busy}");
    assert_eq!(
        env.daemon.logs.prompts(),
        vec!["hello bridge".to_owned(), "busy".to_owned()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn smartui_data_snapshot_and_form_round_trip() {
    let env = TestEnv::start().await;
    let events = env.home.path().join("events");
    std::fs::create_dir_all(&events).expect("events dir");
    let live = events.join("live.jsonl");
    std::fs::write(&live, "{\"kind\":\"tick\"}\n").expect("seed live file");

    let mut ws = env.connect_ws();
    let init = read_text(&mut ws);
    assert!(init.contains("\"type\":\"init\""), "{init}");

    send(
        &mut ws,
        json!({
            "action":"data", "id":"d1", "op":"snapshot",
            "path": live.to_string_lossy(),
        }),
    );
    let snapshot = read_text(&mut ws);
    assert!(snapshot.contains("\"type\":\"data\""), "{snapshot}");
    assert!(snapshot.contains("\"id\":\"d1\""), "{snapshot}");
    assert!(snapshot.contains("\"op\":\"snapshot\""), "{snapshot}");
    assert!(snapshot.contains("tick"), "{snapshot}");

    send(
        &mut ws,
        json!({
            "action":"form", "id":"f1",
            "form":{"form":"demo","action":"submit","values":{"x":1}},
        }),
    );
    let submitted = read_text(&mut ws);
    assert!(submitted.contains("\"type\":\"formAck\""), "{submitted}");
    assert!(
        submitted.contains("\"message\":\"submitted\""),
        "{submitted}"
    );
    let completed = read_text(&mut ws);
    assert!(completed.contains("\"type\":\"formAck\""), "{completed}");
    assert!(
        completed.contains("\"message\":\"agent turn completed\""),
        "{completed}"
    );
    let prompts = env.daemon.logs.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(
        prompts[0].starts_with("[smartui:form] "),
        "prompt was {}",
        prompts[0]
    );
    assert!(prompts[0].contains("\"form\":\"demo\""), "{}", prompts[0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slash_commands_dispatch_without_a_model_turn_and_quit_closes() {
    let env = TestEnv::start().await;
    let mut ws = env.connect_ws();
    let init = read_text(&mut ws);
    assert!(init.contains("\"type\":\"init\""), "{init}");

    send(&mut ws, json!({"action":"submit","prompt":"/help"}));
    let chunk = read_text(&mut ws);
    assert!(chunk.contains("assistant_chunk"), "{chunk}");
    assert!(chunk.contains("Kervan commands"), "{chunk}");
    let result = read_text(&mut ws);
    assert!(result.contains("\"type\":\"result\""), "{result}");
    let done = read_text(&mut ws);
    assert!(done.contains("\"type\":\"submitDone\""), "{done}");

    send(
        &mut ws,
        json!({"action":"submit","prompt":"/projects list"}),
    );
    let projects = read_text(&mut ws);
    assert!(projects.contains("assistant_chunk"), "{projects}");
    assert!(projects.contains("p1"), "{projects}");
    let _ = read_text(&mut ws);
    let _ = read_text(&mut ws);
    assert!(env.daemon.logs.saw_method("projectsList"));
    assert!(env.daemon.logs.prompts().is_empty());

    send(&mut ws, json!({"action":"submit","prompt":"/quit"}));
    let _ = read_text(&mut ws);
    let _ = read_text(&mut ws);
    let done = read_text(&mut ws);
    assert!(done.contains("\"type\":\"submitDone\""), "{done}");
    let (opcode, payload) = read_frame(&mut ws);
    assert_eq!(opcode, 8, "close frame");
    assert_eq!(u16::from_be_bytes([payload[0], payload[1]]), 1000);
    assert!(
        String::from_utf8_lossy(&payload[2..]).contains("Quit requested"),
        "close reason: {}",
        String::from_utf8_lossy(&payload[2..])
    );
    assert!(env.daemon.logs.prompts().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_drains_live_socket_with_restart_close() {
    let mut env = TestEnv::start().await;
    let mut ws = env.connect_ws();
    let init = read_text(&mut ws);
    assert!(init.contains("\"type\":\"init\""), "{init}");
    unsafe {
        libc::kill(env.gateway.id() as i32, libc::SIGTERM);
    }
    let (opcode, payload) = read_frame(&mut ws);
    assert_eq!(opcode, 8, "close frame");
    assert_eq!(u16::from_be_bytes([payload[0], payload[1]]), 1012);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        match env.gateway.try_wait().expect("wait") {
            Some(status) => {
                assert!(status.success(), "SIGTERM must exit 0");
                break;
            }
            None if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            None => panic!("gateway did not drain after SIGTERM"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trust_card_grant_reports_scope_and_closes_cleanly() {
    let env = TestEnv::start().await;
    let untrusted = env.workspace.path().join("untrusted");
    std::fs::create_dir_all(&untrusted).expect("untrusted workspace");
    let query = format!("&cwd={}", untrusted.to_string_lossy());
    let mut ws = env.connect_ws_query(&query);
    let card = read_text(&mut ws);
    assert!(card.contains("\"type\":\"trustCard\""), "{card}");
    assert!(card.contains("canonical_path"), "{card}");

    send(
        &mut ws,
        json!({"action":"trustDecision","choice":"read-only"}),
    );
    let granted = read_text(&mut ws);
    assert!(granted.contains("\"type\":\"trustGranted\""), "{granted}");
    assert!(granted.contains("\"scope\":\"read-only\""), "{granted}");
    let (opcode, payload) = read_frame(&mut ws);
    assert_eq!(opcode, 8, "close frame");
    assert_eq!(u16::from_be_bytes([payload[0], payload[1]]), 1000);
    assert!(env.daemon.logs.saw_method("trust.add"));
    std::thread::sleep(Duration::from_millis(50));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnecting_clients_release_slots_beyond_max_clients() {
    let env = TestEnv::start().await;
    // DEFAULT_MAX_CLIENTS is 32; 35 sequential connect/disconnect cycles
    // prove that closing a client socket terminates the writer task and
    // releases its client slot instead of leaking CLOSE-WAIT sockets.
    for i in 0..35 {
        let mut ws = env.connect_ws();
        let init = read_text(&mut ws);
        assert!(init.contains("\"type\":\"init\""), "cycle {i}: {init}");
        drop(ws);
    }
}

//! Black-box HTTP/WebSocket conformance against the compiled `kervan-web`
//! binary, serving the unchanged `gateways/web/public/` tree.
//!
//! Hermetic: each case spawns the binary with a temp `KERVAN_HOME`/`HOME`, a
//! fixed strong token and an ephemeral loopback port. Nothing touches the real
//! state root, and no daemon is required. Raw socket helpers live in
//! `blackbox_support` so both files stay inside the length budget.

mod blackbox_support;

use blackbox_support::{header, read_frame, request, send_text, ws_handshake, Gateway, TOKEN};
use std::time::{Duration, Instant};

#[test]
fn health_and_auth_probe_match_the_contract() {
    let gateway = Gateway::start();
    let (status, _, body) = gateway.request(&format!(
        "GET /healthz HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        gateway.addr
    ));
    assert_eq!(status, 200);
    assert_eq!(body, b"ok\n");

    // A valid probe first: a wrong guess would arm the shared 250ms backoff.
    let valid = format!("?token={TOKEN}");
    for (query, expected) in [(valid.as_str(), 204), ("?token=wrong-token-value", 401)] {
        let (status, _, _) = gateway.request(&format!(
            "GET /api/auth{query} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            gateway.addr
        ));
        assert_eq!(status, expected, "probe {query}");
    }
}

#[test]
fn entry_token_gate_mints_a_session_cookie_that_reauthenticates() {
    let gateway = Gateway::start();
    let get = |extra: &str| {
        gateway.request(&format!(
            "GET /{extra} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            gateway.addr
        ))
    };
    let (status, head, body) = get(&format!("?token={TOKEN}"));
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&body).contains("<html"));
    let cookie = header(&head, "set-cookie").expect("session cookie");
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    assert!(cookie.contains("Path=/") && cookie.contains("Max-Age="));
    assert!(!cookie.contains("Secure") && !cookie.contains(TOKEN));
    let credential = cookie.split(';').next().expect("cookie pair");
    let (status, _, _) = gateway.request(&format!(
        "GET / HTTP/1.1\r\nHost: {}\r\nCookie: {credential}\r\nConnection: close\r\n\r\n",
        gateway.addr
    ));
    assert_eq!(status, 200);

    // The wrong guess comes last so it cannot throttle the assertions above.
    let (status, _, _) = get("");
    assert_eq!(status, 401);
}

#[test]
fn security_headers_and_static_assets_are_served_unchanged() {
    let gateway = Gateway::start();
    let get = |extra: &str| {
        gateway.request(&format!(
            "GET /app.js{extra} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            gateway.addr
        ))
    };
    let (status, head, body) = get("");
    assert_eq!(status, 200);
    assert_eq!(
        body.as_slice(),
        include_bytes!("../../gateways/web/public/app.js")
    );
    let csp = header(&head, "content-security-policy").expect("CSP");
    assert!(csp.contains("'self'"));
    assert_eq!(header(&head, "referrer-policy"), Some("no-referrer"));
    assert_eq!(header(&head, "x-content-type-options"), Some("nosniff"));
    let etag = header(&head, "etag").expect("ETag").to_owned();

    let (status, head, _) = gateway.request(&format!(
        "GET /app.js HTTP/1.1\r\nHost: {}\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n",
        gateway.addr
    ));
    assert_eq!(status, 200);
    assert_eq!(header(&head, "content-encoding"), Some("gzip"));

    let (status, _, _) = gateway.request(&format!(
        "GET /app.js HTTP/1.1\r\nHost: {}\r\nIf-None-Match: {etag}\r\nConnection: close\r\n\r\n",
        gateway.addr
    ));
    assert_eq!(status, 304);
}

#[test]
fn ws_upgrade_rpc_allowlist_and_restart_close_match_the_contract() {
    let mut gateway = Gateway::start();
    let (status, _, _) = request(
        &gateway.addr,
        format!(
            "GET /ws HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            gateway.addr
        )
        .as_bytes(),
    );
    assert_eq!(status, 401, "upgrade without a token");
    // A wrong guess arms the shared backoff; let it clear before the good one.
    std::thread::sleep(Duration::from_millis(300));

    let mut stream = ws_handshake(&gateway.addr, &format!("Authorization: Bearer {TOKEN}"));
    let (opcode, payload) = read_frame(&mut stream);
    assert_eq!(opcode, 1);
    let init: serde_json::Value = serde_json::from_slice(&payload).expect("init JSON");
    assert_eq!(init["type"], "init");

    send_text(
        &mut stream,
        r#"{"action":"rpc","method":"setConfig","params":{}}"#,
    );
    let (_, payload) = read_frame(&mut stream);
    let frame: serde_json::Value = serde_json::from_slice(&payload).expect("rpcResult JSON");
    assert_eq!(frame["type"], "rpcResult");
    assert_eq!(frame["data"]["error"], "Unsupported rpc method");

    unsafe {
        libc::kill(gateway.child.id() as i32, libc::SIGTERM);
    }
    let (opcode, payload) = read_frame(&mut stream);
    assert_eq!(opcode, 8, "close frame");
    assert_eq!(u16::from_be_bytes([payload[0], payload[1]]), 1012);

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match gateway.child.try_wait().expect("wait") {
            Some(status) => {
                assert!(status.success(), "SIGTERM must exit 0");
                break;
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            None => panic!("gateway did not drain after SIGTERM"),
        }
    }
}

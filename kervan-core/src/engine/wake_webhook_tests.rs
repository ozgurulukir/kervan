use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn request_with(
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    query: Option<&str>,
) -> Result<WebRequest, ParseError> {
    let query_part = query.map(|q| format!("?{q}")).unwrap_or_default();
    let mut head = format!("{method} {path}{query_part} HTTP/1.1\r\nHost: localhost\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    parse_request(head.as_bytes())
}

#[test]
fn test_parse_valid_post() {
    let req = request_with(
        "POST",
        "/wake/pr-review",
        &[("Content-Length", "12"), ("Authorization", "Bearer tok")],
        None,
    )
    .unwrap();
    assert_eq!(req.target, "pr-review");
    assert_eq!(req.content_length, Some(12));
    assert_eq!(req.auth_header.as_deref(), Some("Bearer tok"));
}

#[test]
fn test_parse_rejects_wrong_method_and_path() {
    assert_eq!(
        request_with("GET", "/wake/x", &[("Content-Length", "0")], None).unwrap_err(),
        (405, "Method Not Allowed")
    );
    assert_eq!(
        request_with("POST", "/other/x", &[("Content-Length", "0")], None).unwrap_err(),
        (404, "Not Found")
    );
    assert_eq!(
        request_with("POST", "/wake/", &[("Content-Length", "0")], None).unwrap_err(),
        (404, "Not Found")
    );
}

#[test]
fn test_parse_requires_length_and_rejects_chunked() {
    assert_eq!(
        request_with("POST", "/wake/x", &[], None).unwrap_err(),
        (411, "Length Required")
    );
    assert_eq!(
        request_with(
            "POST",
            "/wake/x",
            &[("Transfer-Encoding", "chunked"), ("Content-Length", "3")],
            None
        )
        .unwrap_err(),
        (400, "Chunked Encoding Not Supported")
    );
}

#[test]
fn test_parse_rejects_conflicting_duplicate_content_length() {
    assert_eq!(
        request_with(
            "POST",
            "/wake/x",
            &[("Content-Length", "3"), ("Content-Length", "4")],
            None
        )
        .unwrap_err(),
        (400, "Bad Request")
    );
    // Identical duplicates are unambiguous and stay valid (RFC 7230 §3.3.3).
    let req = request_with(
        "POST",
        "/wake/x",
        &[("Content-Length", "3"), ("Content-Length", "3")],
        None,
    )
    .unwrap();
    assert_eq!(req.content_length, Some(3));
}

#[test]
fn test_parse_rejects_malformed_content_length_with_400() {
    for value in [
        "abc",
        "12x",
        "+3",
        "-1",
        "",
        "9999999999999999999999999999999999999999",
    ] {
        assert_eq!(
            request_with("POST", "/wake/x", &[("Content-Length", value)], None).unwrap_err(),
            (400, "Bad Request"),
            "malformed Content-Length {value:?} must be 400, not 411"
        );
    }
}

#[test]
fn test_parse_preserves_chunked_across_transfer_encoding_headers() {
    assert_eq!(
        request_with(
            "POST",
            "/wake/x",
            &[
                ("Transfer-Encoding", "chunked"),
                ("Transfer-Encoding", "identity"),
                ("Content-Length", "3"),
            ],
            None
        )
        .unwrap_err(),
        (400, "Chunked Encoding Not Supported")
    );
}

#[test]
fn test_parse_validates_request_line_version_and_token_count() {
    for request_line in [
        "POST /wake/x HTTP/2.0",
        "POST /wake/x HTTP/1.1 extra",
        "POST /wake/x",
    ] {
        let head = format!("{request_line}\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n");
        assert_eq!(
            parse_request(head.as_bytes()).unwrap_err(),
            (400, "Bad Request"),
            "request line {request_line:?} must be rejected"
        );
    }
    // HTTP/1.0 stays accepted for compat; wrong method on a valid version is 405.
    let head = b"POST /wake/x HTTP/1.0\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(parse_request(head).unwrap().content_length, Some(0));
    let head = b"GET /wake/x HTTP/1.0\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(
        parse_request(head).unwrap_err(),
        (405, "Method Not Allowed")
    );
    let head = b" POST /wake/x HTTP/1.1\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(parse_request(head).unwrap_err(), (400, "Bad Request"));
}

#[test]
fn test_parse_rejects_obs_fold_and_malformed_header_lines() {
    for head in [
        &b"POST /wake/x HTTP/1.1\r\nContent-Length: 0\r\n Authorization: Bearer x\r\n\r\n"[..],
        b"POST /wake/x HTTP/1.1\r\nContent-Length: 0\r\nBadHeaderLine\r\n\r\n",
    ] {
        assert_eq!(parse_request(head).unwrap_err(), (400, "Bad Request"));
    }
}

#[test]
fn test_parse_rejects_invalid_field_names_with_400() {
    for head in [
        &b"POST /wake/x HTTP/1.1\r\nContent-Length : 5\r\n\r\nhello"[..],
        b"POST /wake/x HTTP/1.1\r\nContent-Length: 0\r\n\x0bAuthorization: Bearer x\r\n\r\n",
        b"POST /wake/x HTTP/1.1\r\nContent-Length: 0\r\n: junk\r\n\r\n",
        b"POST /wake/x HTTP/1.1\r\nContent-Length: 0\r\nBad Header: x\r\n\r\n",
        b"POST /wake/x HTTP/1.1\r\nContent-Length: 0\r\nTransfer Encoding: chunked\r\n\r\n",
    ] {
        assert_eq!(
            parse_request(head).unwrap_err(),
            (400, "Bad Request"),
            "invalid field name in {head:?} must be 400"
        );
    }
}

#[test]
fn test_parse_rejects_duplicate_auth_headers_with_400() {
    for headers in [
        &[("Authorization", "Bearer a"), ("Authorization", "Bearer b")][..],
        &[("Authorization", "Bearer a"), ("Authorization", "Bearer a")][..],
        &[("X-Kervan-Token", "a"), ("X-Kervan-Token", "b")][..],
        &[("X-Kervan-Token", "a"), ("X-Kervan-Token", "a")][..],
    ] {
        let mut all: Vec<(&str, &str)> = vec![("Content-Length", "0")];
        all.extend_from_slice(headers);
        assert_eq!(
            request_with("POST", "/wake/x", &all, None).unwrap_err(),
            (400, "Bad Request"),
            "duplicate auth headers {headers:?} must be 400"
        );
    }
    // One of each transport is not a duplicate and stays valid.
    let req = request_with(
        "POST",
        "/wake/x",
        &[
            ("Content-Length", "0"),
            ("Authorization", "Bearer a"),
            ("X-Kervan-Token", "a"),
        ],
        None,
    )
    .unwrap();
    assert_eq!(req.auth_header.as_deref(), Some("Bearer a"));
    assert_eq!(req.explicit_token_header.as_deref(), Some("a"));
}

#[test]
fn test_parse_rejects_non_chunked_transfer_encoding_with_content_length() {
    let head = b"POST /wake/x HTTP/1.1\r\nContent-Length: 2\r\nTransfer-Encoding: gzip\r\n\r\n{}";
    assert_eq!(
        parse_request(head).unwrap_err(),
        (400, "Chunked Encoding Not Supported")
    );
}

#[test]
fn test_parse_stops_at_header_terminator_before_body() {
    let head = b"POST /wake/x HTTP/1.1\r\nContent-Length: 2\r\n\r\nContent-Length: 999\r\nAuthorization: Bearer evil\r\n";
    let req = parse_request(head).unwrap();
    assert_eq!(req.content_length, Some(2));
    assert_eq!(req.auth_header, None);
}

#[test]
fn test_authorized_transports() {
    let mut req = request_with(
        "POST",
        "/wake/x",
        &[("Content-Length", "0"), ("Authorization", "Bearer secret")],
        None,
    )
    .unwrap();
    assert!(authorized(&req, "secret"));
    assert!(!authorized(&req, "other"));

    req.auth_header = None;
    req.explicit_token_header = Some("secret".to_string());
    assert!(authorized(&req, "secret"));

    req.explicit_token_header = None;
    assert!(!authorized(&req, "secret"));

    // The query string is not a token transport — URLs leak verbatim
    // into proxies and access logs.
    let query_req = request_with(
        "POST",
        "/wake/x",
        &[("Content-Length", "0")],
        Some("token=secret"),
    )
    .unwrap();
    assert!(!authorized(&query_req, "secret"));
}

#[test]
fn test_authorized_accepts_bearer_scheme_case_insensitively() {
    for scheme in ["Bearer", "bearer", "BEARER", "BeArEr"] {
        let req = request_with(
            "POST",
            "/wake/x",
            &[
                ("Content-Length", "0"),
                ("Authorization", &format!("{scheme} secret")),
            ],
            None,
        )
        .unwrap();
        assert!(
            authorized(&req, "secret"),
            "scheme {scheme} must be accepted"
        );
    }
    let basic = request_with(
        "POST",
        "/wake/x",
        &[("Content-Length", "0"), ("Authorization", "Basic secret")],
        None,
    )
    .unwrap();
    assert!(!authorized(&basic, "secret"));
}

#[test]
fn test_authorized_ignores_empty_bearer_and_falls_back_to_explicit_header() {
    let mut req = request_with(
        "POST",
        "/wake/x",
        &[("Content-Length", "0"), ("Authorization", "Bearer ")],
        None,
    )
    .unwrap();
    // parse_request trims the header value, so set the raw empty-bearer
    // shapes directly to pin the extractor's own filter.
    for empty in ["Bearer ", "Bearer   ", "bearer "] {
        req.auth_header = Some(empty.to_string());
        assert!(!authorized(&req, "secret"), "{empty:?} must not authorize");
        assert!(
            !authorized(&req, ""),
            "{empty:?} must not mint an empty credential"
        );
    }

    req.explicit_token_header = Some("secret".to_string());
    assert!(authorized(&req, "secret"));
}

#[test]
fn test_effective_token_ignores_empty_and_whitespace() {
    assert_eq!(effective_token(None), None);
    assert_eq!(effective_token(Some(String::new())), None);
    assert_eq!(effective_token(Some("   ".to_string())), None);
    assert_eq!(
        effective_token(Some(" hush ".to_string())),
        Some("hush".to_string())
    );
}

#[test]
fn test_percent_decode() {
    assert_eq!(percent_decode("pr-review"), "pr-review");
    assert_eq!(percent_decode("my%20sub"), "my sub");
    assert_eq!(percent_decode("100%"), "100%");
}

#[test]
fn test_timing_safe_eq() {
    assert!(timing_safe_eq(b"abc", b"abc"));
    assert!(!timing_safe_eq(b"abc", b"abd"));
    assert!(!timing_safe_eq(b"abc", b"abcd"));
}

#[tokio::test]
async fn test_webhook_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
    wake.add_subscription(
        "gh-pr".to_string(),
        "team.completed".to_string(),
        "review the PR".to_string(),
        None,
        Some(0),
        None,
        None,
    )
    .await
    .unwrap();

    let fired = Arc::new(AtomicUsize::new(0));
    let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prompts_clone = Arc::clone(&prompts);
    let fired_clone = Arc::clone(&fired);
    let runner: crate::engine::wake::WakeRunner = Arc::new(move |prompt: String, _| {
        fired_clone.fetch_add(1, Ordering::SeqCst);
        prompts_clone.lock().unwrap().push(prompt);
        tokio::spawn(async move { "ok".to_string() })
    });
    wake.set_runner(runner);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, Some("hush".to_string()), Arc::clone(&wake)));

    // Authorized POST fires the subscription.
    let body = b"{\"action\": \"opened\", \"number\": 7}";
    let mut req = format!(
        "POST /wake/gh-pr HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer hush\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(body);

    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.write_all(&req).await.unwrap();
    let response = read_response(&mut sock).await;
    assert!(response.starts_with("HTTP/1.1 202"), "got: {response}");
    assert!(response.contains("\"triggered\":true"));

    for _ in 0..100 {
        if fired.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    assert!(prompts.lock().unwrap()[0].contains("\"number\": 7"));

    // Wrong token → 401.
    let bad = b"POST /wake/gh-pr HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer nope\r\nContent-Length: 2\r\n\r\n{}";
    let mut sock2 = TcpStream::connect(addr).await.unwrap();
    sock2.write_all(bad).await.unwrap();
    let response2 = read_response(&mut sock2).await;
    assert!(response2.starts_with("HTTP/1.1 401"), "got: {response2}");

    // Query-string tokens are not a transport → 401 even with the right
    // secret in the URL.
    let via_query =
        b"POST /wake/gh-pr?token=hush HTTP/1.1\r\nHost: t\r\nContent-Length: 2\r\n\r\n{}";
    let mut sock3 = TcpStream::connect(addr).await.unwrap();
    sock3.write_all(via_query).await.unwrap();
    let response3 = read_response(&mut sock3).await;
    assert!(response3.starts_with("HTTP/1.1 401"), "got: {response3}");

    // Body bytes (including CRLF header-like lines and invalid UTF-8) must
    // never be parsed as HTTP headers.
    let body = b"\r\nContent-Length: 999\r\nAuthorization: Bearer evil\r\n\xff\xfe";
    let mut binary = format!(
        "POST /wake/gh-pr HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer hush\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    binary.extend_from_slice(body);
    let mut sock4 = TcpStream::connect(addr).await.unwrap();
    sock4.write_all(&binary).await.unwrap();
    let response4 = read_response(&mut sock4).await;
    assert!(response4.starts_with("HTTP/1.1 202"), "got: {response4}");
}

#[tokio::test]
async fn test_webhook_without_token_fails_closed_403() {
    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, None, Arc::clone(&wake)));

    let req = b"POST /wake/whatever HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer guess\r\nContent-Length: 2\r\n\r\n{}";
    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.write_all(req).await.unwrap();
    let response = read_response(&mut sock).await;
    assert!(response.starts_with("HTTP/1.1 403"), "got: {response}");
    assert!(response.contains("webhook token not configured"));
}

#[tokio::test]
async fn test_webhook_empty_token_behaves_like_unset() {
    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // A set-but-empty token must not become a valid empty credential.
    tokio::spawn(serve(listener, Some(String::new()), Arc::clone(&wake)));

    let empty_bearer =
        b"POST /wake/x HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer \r\nContent-Length: 2\r\n\r\n{}";
    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.write_all(empty_bearer).await.unwrap();
    let response = read_response(&mut sock).await;
    assert!(response.starts_with("HTTP/1.1 403"), "got: {response}");
}

/// Read until the server closes the connection (Connection: close).
async fn read_response(sock: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(tokio::time::Instant::now() < deadline, "no response");
        match tokio::time::timeout(Duration::from_secs(2), sock.read(&mut chunk)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
            Ok(Err(_)) => break,
        }
    }
    String::from_utf8_lossy(&buf).to_string()
}

/// #1306: the request line is SP-separated with exactly three non-empty
/// tokens. A tab separator, a doubled space, or trailing whitespace yields
/// an empty/whitespace-bearing token and must fail closed with 400; the
/// canonical single-space line still parses.
#[test]
fn request_line_requires_exact_single_space_tokens() {
    let ok = b"POST /wake/x HTTP/1.1\r\nContent-Length: 0\r\n\r\n";
    assert!(parse_request(ok).is_ok(), "canonical request line parses");

    for head in [
        &b"POST\t/wake/x HTTP/1.1\r\nContent-Length: 0\r\n\r\n"[..],
        b"POST  /wake/x HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
        b"POST /wake/x HTTP/1.1 \r\nContent-Length: 0\r\n\r\n",
        b"POST /wake/x  HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
    ] {
        assert_eq!(
            parse_request(head).unwrap_err(),
            (400, "Bad Request"),
            "malformed request line must be rejected: {:?}",
            String::from_utf8_lossy(head)
        );
    }
}

//! Axum router tests for the HTTP security perimeter (#1230). Every case
//! drives `router_with` through `oneshot` with an injected clock, a captured
//! rejection-log sink and a temp public dir — no daemon and no real state root.

use super::*;
use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use std::net::SocketAddr;
use std::sync::Mutex;
use tower::ServiceExt;

const MASTER: &str = "0123456789abcdef0123456789abcdef";
const START: u64 = 1_000_000;

struct Seam {
    now: Arc<Mutex<u64>>,
    lines: Arc<Mutex<Vec<String>>>,
    router: axum::Router,
    _dir: tempfile::TempDir,
}

fn seam(bound_host: Option<&str>, with_token: bool) -> Seam {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("index.html"), b"<html>secure</html>").expect("index");
    std::fs::write(dir.path().join("app.js"), vec![b'x'; 2_048]).expect("js");

    let now = Arc::new(Mutex::new(START));
    let clock = {
        let cell = now.clone();
        Arc::new(move || *cell.lock().unwrap_or_else(|error| error.into_inner()))
    };
    let lines = Arc::new(Mutex::new(Vec::new()));
    let warn = {
        let lines = lines.clone();
        Arc::new(move |message: &str| {
            lines
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(message.to_owned());
        })
    };
    let state = GatewayState::with_seams(
        with_token.then(|| MASTER.to_owned()),
        bound_host.map(str::to_owned),
        dir.path().to_path_buf(),
        clock,
        warn,
    );
    let router = crate::server::router_with(state)
        .layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1234))));
    Seam {
        now,
        lines,
        router,
        _dir: dir,
    }
}

fn request(uri: &str, host: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header("host", host)
        .body(Body::empty())
        .expect("build request")
}

async fn send(seam: &Seam, req: Request<Body>) -> Response {
    seam.router
        .clone()
        .oneshot(req)
        .await
        .expect("router service")
}

fn set_time(seam: &Seam, at: u64) {
    *seam.now.lock().expect("clock lock") = at;
}

fn session_cookie_value(response: &Response) -> String {
    response
        .headers()
        .get("set-cookie")
        .expect("set-cookie header")
        .to_str()
        .expect("utf-8 cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .split_once('=')
        .expect("name=value")
        .1
        .to_owned()
}

#[test]
fn bearer_matches_the_scheme_case_insensitively() {
    for scheme in ["Bearer", "bearer", "BEARER", "BeArEr"] {
        let header = axum::http::HeaderValue::from_str(&format!("{scheme}  {MASTER} "))
            .expect("valid header");
        assert_eq!(bearer(Some(&header)).as_deref(), Some(MASTER));
    }
    assert_eq!(bearer(None), None);
    assert_eq!(
        bearer(Some(&axum::http::HeaderValue::from_static("Basic abc"))),
        None
    );
    assert_eq!(
        bearer(Some(&axum::http::HeaderValue::from_static("Bearer"))),
        None
    );
    // An empty bearer token must not block the session-cookie fallback.
    for empty in ["Bearer ", "Bearer   ", "bearer "] {
        assert_eq!(
            bearer(Some(&axum::http::HeaderValue::from_static(empty))),
            None,
            "{empty:?} must count as no token"
        );
    }
}

#[tokio::test]
async fn auth_probe_accepts_lowercase_bearer_scheme() {
    let seam = seam(Some("127.0.0.1"), true);
    let request = Request::builder()
        .uri("/api/auth")
        .header("host", "localhost")
        .header("authorization", format!("bearer {MASTER}"))
        .body(Body::empty())
        .expect("build request");
    assert_eq!(send(&seam, request).await.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn health_response_carries_security_headers() {
    let seam = seam(None, false);
    let response = send(&seam, request("/healthz", "localhost")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let csp = response.headers()["content-security-policy"]
        .to_str()
        .expect("csp");
    assert!(csp.contains("script-src 'self'"));
    assert_eq!(response.headers()["referrer-policy"], "no-referrer");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn loopback_bind_rejects_a_foreign_host() {
    let seam = seam(Some("127.0.0.1"), true);
    let uri = format!("/api/auth?token={MASTER}");
    let response = send(&seam, request(&uri, "evil.example")).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(response.headers().get("content-security-policy").is_some());
}

#[tokio::test]
async fn master_entry_mints_session_cookie_and_reload_works() {
    let seam = seam(Some("127.0.0.1"), true);

    let denied = send(&seam, request("/", "localhost")).await;
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    // The failed guess buys a short throttle delay; advance past it so the
    // valid master-token entry load is admitted on the same client address.
    set_time(&seam, START + 1_000);

    let uri = format!("/?token={MASTER}");
    let granted = send(&seam, request(&uri, "localhost")).await;
    assert_eq!(granted.status(), StatusCode::OK);
    let cookie_header = granted.headers()["set-cookie"]
        .to_str()
        .expect("utf-8 cookie")
        .to_owned();
    assert!(!cookie_header.contains(MASTER));
    assert!(cookie_header.contains("HttpOnly"));
    assert!(cookie_header.contains("SameSite=Strict"));
    assert!(cookie_header.contains("Max-Age=43200"));

    let credential = session_cookie_value(&granted);
    let reload = Request::builder()
        .uri("/")
        .header("host", "localhost")
        .header("cookie", format!("kervan_web_token={credential}"))
        .body(Body::empty())
        .expect("build reload");
    let response = send(&seam, reload).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("set-cookie").is_none());
}

#[tokio::test]
async fn expired_session_credential_is_rejected() {
    let seam = seam(Some("127.0.0.1"), true);
    let uri = format!("/?token={MASTER}");
    let granted = send(&seam, request(&uri, "localhost")).await;
    let credential = session_cookie_value(&granted);
    set_time(&seam, START + auth_session::SESSION_TTL_MS + 1);

    let reload = Request::builder()
        .uri("/")
        .header("host", "localhost")
        .header("cookie", format!("kervan_web_token={credential}"))
        .body(Body::empty())
        .expect("build reload");
    assert_eq!(send(&seam, reload).await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn auth_lockout_answers_429_with_retry_after_and_suppression() {
    let seam = seam(Some("127.0.0.1"), true);
    // Advance by each exponential delay so every probe is admitted just in
    // time to register a failure, all inside the 60s rejection-log window.
    let delays = [250u64, 500, 1_000, 2_000, 4_000, 8_000, 16_000];
    let mut at = START;
    for index in 0..8 {
        if index > 0 {
            at += delays[index - 1];
            set_time(&seam, at);
        }
        assert_eq!(
            send(&seam, request("/api/auth", "localhost"))
                .await
                .status(),
            StatusCode::UNAUTHORIZED,
            "probe {}",
            index + 1
        );
    }

    let throttled = send(&seam, request("/api/auth", "localhost")).await;
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(throttled.headers()["retry-after"], "300");

    // One more refusal after the log window flushes the suppressed count.
    set_time(&seam, at + 60_001);
    assert_eq!(
        send(&seam, request("/api/auth", "localhost"))
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let lines = seam.lines.lock().expect("log lock");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("(throttled)") && line.contains("(suppressed 8)")),
        "{lines:?}"
    );
}

#[tokio::test]
async fn static_404s_roll_up_into_one_throttled_warning() {
    let seam = seam(None, false);
    for _ in 0..3 {
        let response = send(&seam, request("/missing.js", "localhost")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(response.headers().get("content-security-policy").is_some());
    }
    assert_eq!(seam.lines.lock().expect("log lock").len(), 1);

    set_time(&seam, START + 60_001);
    assert_eq!(
        send(&seam, request("/missing.js", "localhost"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let lines = seam.lines.lock().expect("log lock");
    assert_eq!(lines.len(), 2);
    assert!(lines[1].contains("(suppressed 2)"), "{lines:?}");
}

#[tokio::test]
async fn traversal_is_forbidden_and_assets_get_etag_gzip() {
    let seam = seam(None, false);
    assert_eq!(
        send(&seam, request("/../secret.txt", "localhost"))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let asset = Request::builder()
        .uri("/app.js")
        .header("host", "localhost")
        .header("accept-encoding", "gzip")
        .body(Body::empty())
        .expect("build asset request");
    let response = send(&seam, asset).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-encoding"], "gzip");
    let etag = response.headers()["etag"]
        .to_str()
        .expect("etag")
        .to_owned();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read body");
    assert!(!body.is_empty());

    let conditional = Request::builder()
        .uri("/app.js")
        .header("host", "localhost")
        .header("if-none-match", &etag)
        .body(Body::empty())
        .expect("build conditional request");
    assert_eq!(
        send(&seam, conditional).await.status(),
        StatusCode::NOT_MODIFIED
    );
}

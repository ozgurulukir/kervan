//! Unit tests for the WS route's pure seams (no socket, no daemon).

use super::{dispatch_text, query_token, RESTART_CLOSE_CODE};
use axum::http::Uri;

#[test]
fn query_token_decodes_and_ignores_other_params() {
    let uri: Uri = "/ws?model=claude&token=abc%20123".parse().unwrap();
    assert_eq!(query_token(&uri).as_deref(), Some("abc 123"));
    let empty: Uri = "/ws?token=".parse().unwrap();
    assert_eq!(query_token(&empty).as_deref(), Some(""));
    let absent: Uri = "/ws".parse().unwrap();
    assert_eq!(query_token(&absent), None);
}

#[tokio::test]
async fn disallowed_rpc_method_is_rejected_before_any_daemon_call() {
    let frame = dispatch_text(r#"{"action":"rpc","method":"setConfig","params":{}}"#).await;
    assert!(frame.contains("rpcResult"), "{frame}");
    assert!(frame.contains("Unsupported rpc method"), "{frame}");
    assert!(!frame.contains("daemon"), "{frame}");
}

#[tokio::test]
async fn allowed_rpc_method_reaches_the_offline_seam() {
    let frame = dispatch_text(r#"{"action":"rpc","method":"projectsList","params":{}}"#).await;
    assert!(frame.contains("\"type\":\"error\""), "{frame}");
    assert!(frame.contains("daemon not connected"), "{frame}");
}

#[tokio::test]
async fn mailbox_and_unknown_actions_fail_closed() {
    let frame = dispatch_text(r#"{"action":"mailbox","method":"wipeAll","params":{}}"#).await;
    assert!(frame.contains("mailboxResult"), "{frame}");
    assert!(frame.contains("Unsupported mailbox method"), "{frame}");
    let frame = dispatch_text(r#"{"action":"unknown"}"#).await;
    assert!(frame.contains("unsupported action"), "{frame}");
    let frame = dispatch_text("not json").await;
    assert!(frame.contains("malformed frame"), "{frame}");
}

#[test]
fn restart_close_code_is_the_transient_browser_code() {
    assert_eq!(RESTART_CLOSE_CODE, 1012);
}

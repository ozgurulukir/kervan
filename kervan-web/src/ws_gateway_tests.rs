//! Unit tests for the WS route's pure seams (no socket, no daemon).

use super::{query_token, RESTART_CLOSE_CODE, RESTART_REASON, WS_PATH};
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

#[test]
fn restart_close_code_is_the_transient_browser_code() {
    assert_eq!(RESTART_CLOSE_CODE, 1012);
    assert_eq!(WS_PATH, "/ws");
    assert!(RESTART_REASON.contains("restart"));
}

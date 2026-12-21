//! Unit tests for the connection setup helpers.

use super::query_param;
use crate::data_channel::DataMsg;
use crate::test_support::RecordingSink;
use crate::ws_data_actor::send_data_error;
use axum::http::Uri;
use serde_json::json;
use std::sync::Arc;

#[test]
fn query_param_decodes_one_named_parameter() {
    let uri: Uri = "/ws?cwd=%2Ftmp%2Fw&session=home&token=abc".parse().unwrap();
    assert_eq!(query_param(&uri, "cwd").as_deref(), Some("/tmp/w"));
    assert_eq!(query_param(&uri, "session").as_deref(), Some("home"));
    assert_eq!(query_param(&uri, "missing"), None);
}

#[test]
fn data_error_replies_only_when_correlatable() {
    let sink = RecordingSink::new();
    let sink_trait: Arc<dyn crate::sink::MessageSink> = Arc::new(sink.clone());
    let message = DataMsg::from_value(&json!({ "id": "req-1" }));
    send_data_error(&sink_trait, &message, "denied");
    let sent = sink.messages();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("\"op\":\"error\""));
    assert!(sent[0].contains("\"id\":\"req-1\""));
    send_data_error(&sink_trait, &DataMsg::from_value(&json!({})), "ignored");
    assert_eq!(sink.len(), 1);
}

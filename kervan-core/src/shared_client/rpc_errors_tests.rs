//! Regression tests for #1193: known methods with bad params are -32602,
//! unknown methods stay -32601, and discarded sends are logged.

use super::{parse_failure, report_send, send_parse_failure};
use kervan_core::ipc::protocol::{JsonRpcErrorResponse, JsonRpcRequest, RequestId};
use kervan_core::ipc::router::{parse_client_method, RouterError};
use kervan_core::ipc::server::IpcServer;
use std::io::{Error as IoError, ErrorKind, Write};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, BufReader};

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn captured(emit: impl FnOnce()) -> String {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let writer = {
        let buf = Arc::clone(&buf);
        move || CaptureWriter(Arc::clone(&buf))
    };
    let subscriber = tracing_subscriber::fmt()
        .with_writer(writer)
        .without_time()
        .finish();
    tracing::subscriber::with_default(subscriber, emit);
    let bytes = buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
    String::from_utf8(bytes).expect("subscriber writes UTF-8")
}

fn request(method: &str, params: serde_json::Value) -> JsonRpcRequest {
    JsonRpcRequest {
        jsonrpc: "2.0".into(),
        method: method.into(),
        params,
        id: RequestId::Number(7),
    }
}

#[test]
fn known_method_with_bad_params_is_invalid_params_and_logs_serde_detail() {
    let err = parse_client_method(&request("listTools", serde_json::json!({"bad": true})))
        .expect_err("non-empty map is not valid params for a unit variant");
    let RouterError::InvalidParams(detail) = &err else {
        panic!("expected invalid params, got {err:?}");
    };
    let log = captured(|| {
        let (code, message) = parse_failure(&err);
        assert_eq!(code, -32602);
        assert_eq!(message, "Invalid params");
        assert!(
            !message.contains(detail),
            "serde detail must stay in the log"
        );
    });
    assert!(
        log.contains("shared RPC invalid params") && log.contains(detail),
        "serde detail was not logged: {log}"
    );
}

#[test]
fn unknown_method_stays_method_not_found() {
    let err = parse_client_method(&request("notARealMethod", serde_json::Value::Null))
        .expect_err("unregistered method must fail");
    let RouterError::UnknownMethod(method) = &err else {
        panic!("expected unknown method, got {err:?}");
    };
    assert_eq!(method, "notARealMethod");
    let log = captured(|| {
        let (code, message) = parse_failure(&err);
        assert_eq!(code, -32601);
        assert!(message.contains("notARealMethod"));
    });
    assert!(
        !log.contains("invalid params"),
        "unknown method logged as bad params: {log}"
    );
}

#[tokio::test]
async fn parse_failure_writes_the_distinct_code_to_the_wire() {
    let dir = tempdir().unwrap();
    let sock = dir.path().join("rpc.sock");
    let server = IpcServer::bind(&sock).await.unwrap();
    let client = kervan_core::platform::ipc::connect(&sock).await.unwrap();
    let conn = server.accept().await.unwrap();
    let (_reader, writer) = conn.into_split();

    let bad = parse_client_method(&request("listTools", serde_json::json!({"bad": true})))
        .expect_err("bad params");
    send_parse_failure(&writer, RequestId::Number(7), &bad).await;
    let unknown =
        parse_client_method(&request("nope", serde_json::Value::Null)).expect_err("unknown method");
    send_parse_failure(&writer, RequestId::Number(8), &unknown).await;
    drop(writer);

    let mut lines = BufReader::new(client).lines();
    let first: JsonRpcErrorResponse =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    let second: JsonRpcErrorResponse =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(first.error.code, -32602);
    assert_eq!(first.id, Some(RequestId::Number(7)));
    assert_eq!(second.error.code, -32601);
    assert_eq!(second.id, Some(RequestId::Number(8)));
}

#[test]
fn send_failure_is_logged_with_context() {
    let log = captured(|| {
        report_send(
            "doc upload",
            Err(IoError::new(ErrorKind::BrokenPipe, "gone")),
        );
        report_send("doc upload", Ok(()));
    });
    assert!(
        log.contains("shared RPC send failed (doc upload)") && log.contains("gone"),
        "send failure was swallowed: {log}"
    );
    assert_eq!(log.lines().count(), 1, "successful sends must not log");
}

/// #1193: every IPC send in the shared client must be observed. This catches
/// both `let _ = conn_guard.send_...` and a bare discarded `send_...().await;`
/// written as the tail expression of a block (#1223 review).
#[test]
fn no_ipc_send_result_is_discarded() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/shared_client");
    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("shared_client source dir") {
        let path = entry.expect("readable entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("readable Rust source");
        let mut offset = 0;
        while let Some(start) = source[offset..].find("let _ =").map(|i| offset + i) {
            let statement = &source[start..];
            let end = statement
                .find(".await;")
                .map(|i| start + i + ".await;".len())
                .unwrap_or(start + "let _ =".len());
            let candidate = &source[start..end];
            if [
                ".send_response(",
                ".send_error(",
                ".send_error_with_data(",
                ".send_notification(",
            ]
            .iter()
            .any(|method| candidate.contains(method))
            {
                offenders.push(format!(
                    "{}:{}",
                    path.file_name().unwrap().to_string_lossy(),
                    source[..start].lines().count() + 1
                ));
            }
            offset = start + "let _ =".len();
        }

        for method in [
            ".send_response(",
            ".send_error(",
            ".send_error_with_data(",
            ".send_notification(",
        ] {
            let mut offset = 0;
            while let Some(start) = source[offset..].find(method).map(|i| offset + i) {
                // Walk back to the start of the enclosing statement: a
                // `log_send(` can sit a line above a multi-line send call.
                let before = &source[..start];
                let window_start = before
                    .rfind(';')
                    .map(|i| i + 1)
                    .unwrap_or(0)
                    .max(start.saturating_sub(2000));
                let end = source[start..]
                    .find(';')
                    .map(|i| start + i + 1)
                    .unwrap_or(source.len());
                let statement = &source[window_start..end];
                let observed = [
                    "log_send(",
                    "report_send(",
                    "let ",
                    "return ",
                    "match ",
                    "?;",
                    ".unwrap()",
                    ".expect(",
                    ".is_err()",
                    ".is_ok()",
                    ".ok()",
                ]
                .iter()
                .any(|marker| statement.contains(marker));
                if !observed {
                    offenders.push(format!(
                        "{}:{} (bare send)",
                        path.file_name().unwrap().to_string_lossy(),
                        source[..start].lines().count() + 1
                    ));
                }
                offset = start + method.len();
            }
        }
    }
    assert!(offenders.is_empty(), "discarded IPC sends: {offenders:?}");
}

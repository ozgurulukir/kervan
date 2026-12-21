//! Hermetic trust-grant tests: an injected fake drives the exact call order
//! and every failure path without a daemon.

use std::path::Path;

use serde_json::{json, Value};

use super::{
    grant_workspace_trust, trust_grant_remediation, GrantWorkspaceTrustOptions, TrustGrantIpc,
    TrustGrantScope, TRUST_GRANT_SESSION,
};

#[derive(Default)]
struct FakeIpc {
    log: Vec<String>,
    calls: Vec<(String, Value)>,
    fail_on: Option<&'static str>,
    disconnects: usize,
    fail_disconnect: bool,
}

impl TrustGrantIpc for FakeIpc {
    async fn connect(&mut self, socket_path: &Path) -> Result<(), String> {
        self.log.push("connect".into());
        self.calls
            .push(("connect".into(), json!(socket_path.to_string_lossy())));
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.log.push(format!("request:{method}"));
        self.calls.push((method.to_owned(), params));
        if self.fail_on == Some(method) {
            return Err(format!("{method} refused"));
        }
        if method == "trust.add" {
            Ok(json!({ "success": true, "entry": { "via": "web" } }))
        } else {
            Ok(json!({ "session_id": "home", "model": "test-model" }))
        }
    }

    async fn disconnect(&mut self) -> Result<(), String> {
        self.log.push("disconnect".into());
        self.disconnects += 1;
        if self.fail_disconnect {
            Err("EPIPE".into())
        } else {
            Ok(())
        }
    }
}

fn opts(scope: TrustGrantScope) -> GrantWorkspaceTrustOptions<'static> {
    GrantWorkspaceTrustOptions {
        socket_path: Path::new("/tmp/throwaway/kervan.sock"),
        path: "/repo",
        scope,
        cwd: "/daemon/home",
    }
}

fn params_for<'a>(calls: &'a [(String, Value)], method: &str) -> Option<&'a Value> {
    calls
        .iter()
        .find(|(name, _)| name == method)
        .map(|(_, params)| params)
}

#[tokio::test]
async fn handshake_comes_first_then_the_gated_write_then_close() {
    let mut ipc = FakeIpc::default();
    let result = grant_workspace_trust(&mut ipc, &opts(TrustGrantScope::Full))
        .await
        .expect("grant succeeds");
    assert_eq!(
        ipc.log,
        [
            "connect",
            "request:initialize",
            "request:trust.add",
            "disconnect"
        ]
    );
    assert_eq!(ipc.disconnects, 1);
    assert_eq!(result["success"], true);
    assert_eq!(result["entry"]["via"], "web");
}

#[tokio::test]
async fn initialize_uses_gate_exempt_home_session_not_the_granted_path() {
    let mut ipc = FakeIpc::default();
    grant_workspace_trust(&mut ipc, &opts(TrustGrantScope::ReadOnly))
        .await
        .unwrap();
    let init = params_for(&ipc.calls, "initialize").expect("initialize was sent");
    assert_eq!(init["shared_session_id"], TRUST_GRANT_SESSION);
    assert_eq!(init["shared_session_id"], "home");
    assert_eq!(init["settings"], json!({}));
    assert_eq!(init["protocol_version"], "1");
    assert_eq!(init["cwd"], "/daemon/home");
    assert_ne!(init["cwd"], "/repo");
    assert_eq!(ipc.calls[0].0, "connect");
    assert_eq!(ipc.calls[0].1, json!("/tmp/throwaway/kervan.sock"));
}

#[tokio::test]
async fn trust_add_carries_via_web_and_the_operator_scope() {
    for (scope, expected) in [
        (TrustGrantScope::Full, "full"),
        (TrustGrantScope::ReadOnly, "read-only"),
    ] {
        let mut ipc = FakeIpc::default();
        grant_workspace_trust(&mut ipc, &opts(scope)).await.unwrap();
        let add = params_for(&ipc.calls, "trust.add").unwrap();
        assert_eq!(
            add,
            &json!({ "path": "/repo", "scope": expected, "via": "web" })
        );
    }
}

#[tokio::test]
async fn refused_write_or_handshake_still_closes_and_propagates() {
    let mut ipc = FakeIpc {
        fail_on: Some("trust.add"),
        ..Default::default()
    };
    let err = grant_workspace_trust(&mut ipc, &opts(TrustGrantScope::Full))
        .await
        .unwrap_err();
    assert!(err.contains("trust.add refused"));
    assert_eq!(
        ipc.disconnects, 1,
        "a failed grant never leaks a connection"
    );

    let mut ipc = FakeIpc {
        fail_on: Some("initialize"),
        ..Default::default()
    };
    let err = grant_workspace_trust(&mut ipc, &opts(TrustGrantScope::Full))
        .await
        .unwrap_err();
    assert!(err.contains("initialize refused"));
    assert!(
        params_for(&ipc.calls, "trust.add").is_none(),
        "no gated write after a failed handshake"
    );
    assert_eq!(ipc.disconnects, 1);
}

#[tokio::test]
async fn a_close_error_never_masks_the_grant_outcome() {
    let mut ipc = FakeIpc {
        fail_disconnect: true,
        ..Default::default()
    };
    let result = grant_workspace_trust(&mut ipc, &opts(TrustGrantScope::Full))
        .await
        .expect("a successful grant stays successful");
    assert_eq!(result["success"], true);
}

#[test]
fn remediation_names_the_host_command_before_the_reload() {
    let text = trust_grant_remediation("/repo");
    let add = text.find("kervan trust add").unwrap();
    let reload = text.find("kervan config reload").unwrap();
    assert!(add < reload);
    assert!(text.contains("/repo"));
}

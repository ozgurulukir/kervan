//! Web trust-card grant handshake (`trustGrant.ts` port).
//!
//! A grant used to open a fresh connection and send `trust.add` as the first
//! frame; the daemon drops anything before `initialize`, so the card looped
//! forever. The honest flow is handshake first, then the write, on ONE
//! connection. The `home` session is gate-exempt: the daemon substitutes its
//! own private workspace for that session's cwd, so this connection never
//! asks the gate to trust the very path it is about to grant.

use std::path::Path;
use std::time::Duration;

use kervan_core::ipc::router::ClientMethod;
use serde_json::Value;

use crate::ipc_client::{InitParams, IpcClient, IpcClientError};

/// The shared session id the daemon exempts from the workspace trust gate.
pub const TRUST_GRANT_SESSION: &str = "home";

/// Scopes the card can send; `deny` never reaches this flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustGrantScope {
    Full,
    ReadOnly,
}

impl TrustGrantScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::ReadOnly => "read-only",
        }
    }
}

pub struct GrantWorkspaceTrustOptions<'a> {
    pub socket: &'a Path,
    /// The workspace the operator approved (canonical path from the deny).
    pub path: &'a str,
    pub scope: TrustGrantScope,
    /// Daemon default workspace — required by `initialize`, inert for `home`.
    pub cwd: &'a Path,
    pub timeout: Duration,
}

/// Human remediation shown when the card's grant fails.
pub fn trust_grant_remediation(workspace_path: &str) -> String {
    format!("run `kervan trust add '{workspace_path}'` then `kervan config reload` on the host")
}

/// Grant `path` with `scope` over one short-lived connection: initialize
/// (gate-exempt `home`) -> trust.add (`via="web"`) -> close. Dropping the
/// client closes the socket on success and on every error path, and a close
/// failure can never mask the grant outcome (RAII, no explicit disconnect).
pub async fn grant_workspace_trust(
    options: &GrantWorkspaceTrustOptions<'_>,
) -> Result<Value, IpcClientError> {
    let client = IpcClient::connect(options.socket).await?;
    let mut init = InitParams::new(options.cwd);
    init.shared_session_id = Some(TRUST_GRANT_SESSION.to_owned());

    client.initialize(&init, options.timeout).await?;
    client
        .call(
            ClientMethod::TrustAdd {
                path: options.path.to_owned(),
                scope: Some(options.scope.as_str().to_owned()),
                via: Some("web".to_owned()),
            },
            options.timeout,
        )
        .await
}

#[cfg(test)]
#[path = "trust_grant_tests.rs"]
mod tests;

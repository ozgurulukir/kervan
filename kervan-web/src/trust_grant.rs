//! Web trust-card grant handshake, ported from `gateways/web/src/trustGrant.ts`.
//!
//! The daemon refuses anything before `initialize`, and `trust.add` is gated
//! behind it. The grant therefore handshakes first on ONE connection using the
//! gate-exempt `home` session, then performs the write, then closes. Every exit
//! path disconnects, and a close error never masks the grant outcome.

use std::future::Future;
use std::path::Path;

use serde_json::{json, Value};

use crate::ipc::IpcClient;
use crate::trust_card::TrustChoice;

/// Shared session id the daemon exempts from the workspace trust gate.
pub const TRUST_GRANT_SESSION: &str = "home";

/// Scopes the card can send — `deny` never reaches this module.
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

impl From<TrustChoice> for Option<TrustGrantScope> {
    fn from(choice: TrustChoice) -> Self {
        match choice {
            TrustChoice::Full => Some(TrustGrantScope::Full),
            TrustChoice::ReadOnly => Some(TrustGrantScope::ReadOnly),
            TrustChoice::Deny => None,
        }
    }
}

pub struct GrantWorkspaceTrustOptions<'a> {
    pub socket_path: &'a Path,
    pub path: &'a str,
    pub scope: TrustGrantScope,
    pub cwd: &'a str,
}

/// Only the methods this flow needs; injected so a fake can drive it and
/// assert the exact call order.
pub trait TrustGrantIpc {
    fn connect(&mut self, socket_path: &Path) -> impl Future<Output = Result<(), String>>;
    fn request(
        &mut self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, String>>;
    fn disconnect(&mut self) -> impl Future<Output = Result<(), String>>;
}

/// Grant `path` with `scope` over one connection: `initialize` (gate-exempt
/// `home`) → `trust.add` (`via="web"`) → close.
pub async fn grant_workspace_trust<I: TrustGrantIpc>(
    ipc: &mut I,
    opts: &GrantWorkspaceTrustOptions<'_>,
) -> Result<Value, String> {
    let outcome = try_grant(ipc, opts).await;
    let _ = ipc.disconnect().await;
    outcome
}

async fn try_grant<I: TrustGrantIpc>(
    ipc: &mut I,
    opts: &GrantWorkspaceTrustOptions<'_>,
) -> Result<Value, String> {
    ipc.connect(opts.socket_path).await?;
    // The handshake comes FIRST; nothing else is accepted before it, and the
    // `home` session keeps this connection outside the trust gate.
    ipc.request(
        "initialize",
        json!({
            "cwd": opts.cwd,
            "settings": {},
            "protocol_version": "1",
            "shared_session_id": TRUST_GRANT_SESSION,
        }),
    )
    .await?;
    // Only now is the gated write reachable at all.
    ipc.request(
        "trust.add",
        json!({ "path": opts.path, "scope": opts.scope.as_str(), "via": "web" }),
    )
    .await
}

/// Human remediation shown when the card's grant fails.
pub fn trust_grant_remediation(workspace_path: &str) -> String {
    format!("run `kervan trust add '{workspace_path}'` then `kervan config reload` on the host")
}

impl TrustGrantIpc for IpcClient {
    async fn connect(&mut self, _socket_path: &Path) -> Result<(), String> {
        // The client is constructed already connected to `socket_path`.
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.raw_request(method, params, crate::ipc::DEFAULT_REQUEST_TIMEOUT)
            .await
            .map_err(|e| e.to_string())
    }

    async fn disconnect(&mut self) -> Result<(), String> {
        // The transport closes when the short-lived client is dropped.
        Ok(())
    }
}

#[cfg(test)]
#[path = "trust_grant_tests.rs"]
mod tests;

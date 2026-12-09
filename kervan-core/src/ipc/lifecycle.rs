//! IPC connection lifecycle handlers: `initialize` handshake and session
//! history restoration. Last-client disconnect cleanup lives in
//! [`crate::ipc::lifecycle_close`].

use std::path::PathBuf;

use crate::ipc::protocol::{
    JsonRpcMessage, JsonRpcRequest, RequestId, IPC_PROTOCOL_VERSION, JSONRPC_INVALID_PARAMS,
    JSONRPC_INVALID_REQUEST, JSONRPC_SESSION_BUSY,
};
use crate::ipc::router::{parse_client_method, ClientMethod};
use crate::ipc::server::{IpcConnection, IpcError};

pub use crate::ipc::lifecycle_close::{lc_session_close, SessionCloseDeps};
pub use crate::ipc::lifecycle_resume::lc_restore_session_history;

/// Read and parse the next JSON-RPC request during the pre-`initialize`
/// handshake phase. Returns `None` on disconnect or invalid request.
pub async fn lc_read_next_init_request(
    conn: &mut IpcConnection,
) -> Option<(JsonRpcRequest, ClientMethod)> {
    let msg = match conn.recv_message().await {
        Ok(msg) => msg,
        Err(IpcError::ConnectionClosed) => {
            crate::log_lifecycle!(info, "Client disconnected before initialize");
            return None;
        }
        Err(e) => {
            crate::log_lifecycle!(warn, "Error reading init: {e}");
            return None;
        }
    };

    match msg {
        JsonRpcMessage::Request(req) => match parse_client_method(&req) {
            Ok(method) => Some((req, method)),
            Err(e) => {
                let _ = conn
                    .send_error(
                        Some(req.id),
                        JSONRPC_INVALID_REQUEST,
                        format!("Invalid init: {e}"),
                    )
                    .await;
                None
            }
        },
        _ => None,
    }
}

/// Helper to extract list of accepted model and profile names from config (#502).
pub fn get_accepted_models(config: &crate::config::KervanConfig) -> Vec<String> {
    let mut models = Vec::new();
    if !config.model.trim().is_empty() {
        models.push(config.model.clone());
    }
    for (name, prof) in &config.model_profiles {
        if !models.contains(name) {
            models.push(name.clone());
        }
        if !prof.model.trim().is_empty() && !models.contains(&prof.model) {
            models.push(prof.model.clone());
        }
    }
    models.sort();
    models
}

/// Model resolution precedence order (#502):
/// 1. Client-supplied initialize `model` parameter
/// 2. Environment variable `ANTHROPIC_MODEL`
/// 3. Configured default `model` from ~/.kervan/config.json
pub fn resolve_model_precedence(
    client_model: Option<String>,
    env_model: Option<String>,
    config_model: &str,
) -> String {
    client_model
        .filter(|m| !m.trim().is_empty())
        .or_else(|| env_model.filter(|m| !m.trim().is_empty()))
        .unwrap_or_else(|| config_model.to_string())
}

/// Validate that the first non-recovery request is a compatible `initialize`
/// handshake. Returns `None` after sending the error response on failure.
pub async fn lc_validate_initialize(
    conn: &mut IpcConnection,
    init_request: JsonRpcRequest,
    init_method: ClientMethod,
    config: &crate::config::KervanConfig,
) -> Option<(
    RequestId,
    PathBuf,
    Option<String>,
    Option<String>,
    serde_json::Value,
)> {
    let init_id = init_request.id.clone();
    let (
        init_cwd,
        init_model,
        init_settings,
        init_resume_session_id,
        init_shared_session_id,
        init_protocol_version,
    ) = match init_method {
        ClientMethod::Initialize {
            cwd: c,
            model: m,
            settings: st,
            protocol_version: p,
            resume_session_id: r,
            shared_session_id: s,
        } => (c, m, st, r, s, p),
        _ => {
            let _ = conn
                .send_error(
                    Some(init_request.id),
                    JSONRPC_INVALID_REQUEST,
                    "Expected 'initialize' as first request".into(),
                )
                .await;
            return None;
        }
    };

    // #457 finding 2: the version check used to be nested in an optional
    // branch, so a client that OMITTED the field bypassed negotiation
    // entirely. A declared version must match, and an absent version is
    // refused — every shipped client sends it (lockstep release policy);
    // silently negotiating with an undeclared-version peer is exactly the
    // stale-client hole this check exists for.
    match init_protocol_version {
        Some(protocol_version) if protocol_version == IPC_PROTOCOL_VERSION => {}
        Some(protocol_version) => {
            let _ = conn
                .send_error(
                    Some(init_id),
                    JSONRPC_SESSION_BUSY,
                    format!(
                        "Incompatible IPC protocol version '{}'; daemon supports '{}'. Upgrade the client or daemon.",
                        protocol_version, IPC_PROTOCOL_VERSION
                    ),
                )
                .await;
            return None;
        }
        None => {
            let _ = conn
                .send_error(
                    Some(init_id),
                    JSONRPC_SESSION_BUSY,
                    format!(
                        "Missing IPC protocol version: the client must declare \"protocol_version\": \"{}\" in initialize (#457). Upgrade the client.",
                        IPC_PROTOCOL_VERSION
                    ),
                )
                .await;
            return None;
        }
    }

    if init_resume_session_id.is_some() {
        let _ = conn
            .send_error(
                Some(init_id),
                JSONRPC_INVALID_PARAMS,
                "resume_session_id is not supported; use shared_session_id instead".into(),
            )
            .await;
        return None;
    }

    // #502: Validate client-supplied model against configured profiles and model names
    if let Some(ref model_name) = init_model {
        let accepted = get_accepted_models(config);
        if !accepted.iter().any(|m| m.eq_ignore_ascii_case(model_name)) {
            let _ = conn
                .send_error(
                    Some(init_id),
                    JSONRPC_INVALID_PARAMS,
                    format!(
                        "Unknown model '{}'. Accepted models: {}. To fix, specify a configured model or profile in ~/.kervan/config.json.",
                        model_name,
                        accepted.join(", ")
                    ),
                )
                .await;
            return None;
        }
    }

    // #502: Validate client-supplied settings payload
    if !init_settings.is_null() {
        if let Some(obj) = init_settings.as_object() {
            let unknown_keys: Vec<_> = obj.keys().filter(|k| *k != "thinking").cloned().collect();
            if !unknown_keys.is_empty() {
                let _ = conn
                    .send_error(
                        Some(init_id),
                        JSONRPC_INVALID_PARAMS,
                        format!(
                            "Unsupported settings keys: '{}'. Supported settings: 'thinking'. Use the top-level 'model' field to select a model.",
                            unknown_keys.join(", ")
                        ),
                    )
                    .await;
                return None;
            }
        }
    }

    Some((
        init_id,
        init_cwd,
        init_model,
        init_shared_session_id,
        init_settings,
    ))
}

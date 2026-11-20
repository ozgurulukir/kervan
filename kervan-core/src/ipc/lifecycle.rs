//! IPC connection lifecycle handlers: `initialize` handshake and session
//! history restoration. Last-client disconnect cleanup lives in
//! [`crate::ipc::lifecycle_close`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::engine::session_memory::SessionMemory;
use crate::engine::shared_session::SharedSession;
use crate::engine::transcript::{
    find_latest_session_for_cwd, rebuild_messages_from_transcript,
    rebuild_messages_from_transcript_limited, TranscriptWriter,
};
use crate::ipc::protocol::{
    JsonRpcMessage, JsonRpcRequest, RequestId, IPC_PROTOCOL_VERSION, JSONRPC_INVALID_PARAMS,
    JSONRPC_INVALID_REQUEST,
};
use crate::ipc::router::{parse_client_method, ClientMethod};
use crate::ipc::server::{IpcConnection, IpcError};
use crate::models::message::{Message, MessageContent, SystemSubtype};

pub use crate::ipc::lifecycle_close::{lc_session_close, SessionCloseDeps};

/// Read and parse the next JSON-RPC request during the pre-`initialize`
/// handshake phase. Returns `None` on disconnect or invalid request.
pub async fn lc_read_next_init_request(
    conn: &mut IpcConnection,
) -> Option<(JsonRpcRequest, ClientMethod)> {
    let msg = match conn.recv_message().await {
        Ok(msg) => msg,
        Err(IpcError::ConnectionClosed) => {
            eprintln!("Client disconnected before initialize");
            return None;
        }
        Err(e) => {
            eprintln!("Error reading init: {e}");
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
                    -32001,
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
                    -32001,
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
            let unknown_keys: Vec<_> = obj
                .keys()
                .filter(|k| *k != "thinking" && *k != "model")
                .cloned()
                .collect();
            if !unknown_keys.is_empty() {
                let _ = conn
                    .send_error(
                        Some(init_id),
                        JSONRPC_INVALID_PARAMS,
                        format!(
                            "Unsupported settings keys: '{}'. Supported settings: 'thinking'.",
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

/// Restore session history for a shared session: snapshot-first, legacy
/// transcript fallback. Returns the final `resumed` flag.
pub async fn lc_restore_session_history(
    session: &Arc<SharedSession>,
    is_new: bool,
    mut resumed: bool,
    work_cwd: &Path,
    session_id: &str,
) -> bool {
    let current_msg_count = session.engine_read().await.get_messages().len();
    if (is_new || current_msg_count == 0) && !resumed {
        let cwd_str_for_resume = work_cwd.to_string_lossy().to_string();
        if let Some(rid) = find_latest_session_for_cwd(&cwd_str_for_resume, session_id) {
            match TranscriptWriter::load_async(&rid).await {
                Ok(entries) => {
                    let entry_count = entries.len();
                    let old_summary_obj = SessionMemory::load(&rid);
                    let old_summary = old_summary_obj.get();
                    let has_summary = old_summary_obj.is_available();

                    let messages = if has_summary {
                        let tail_size = 200.min(entry_count);
                        eprintln!(
                            "Session resume: loading pre-written summary + {} recent entries (of {} total)",
                            tail_size, entry_count
                        );
                        rebuild_messages_from_transcript_limited(
                            &entries,
                            tail_size,
                            Some(&old_summary),
                        )
                    } else if entry_count <= 400 {
                        eprintln!(
                            "Session resume: small session ({} entries), rebuilding all",
                            entry_count
                        );
                        rebuild_messages_from_transcript(&entries)
                    } else {
                        let tail_size = 200.min(entry_count);
                        eprintln!(
                            "WARNING: Large session ({} entries) with no pre-written summary. \
                             Loading only last {} entries. Context from earlier turns may be lost. \
                             (Summary will be generated during this session for next time.)",
                            entry_count, tail_size
                        );
                        let mut msgs =
                            rebuild_messages_from_transcript_limited(&entries, tail_size, None);

                        if !msgs.is_empty() {
                            let warning = Message {
                                uuid: uuid::Uuid::new_v4().to_string(),
                                timestamp: chrono::Utc::now().to_rfc3339(),
                                content: MessageContent::System {
                                    subtype: SystemSubtype::CompactBoundary,
                                    content: format!(
                                        "[Session resumed — {} earlier conversation entries were omitted because no summary was available. \
                                         The current session will generate one for next time.]",
                                        entry_count - tail_size
                                    ),
                                },
                            };
                            msgs.insert(0, warning);
                        }
                        msgs
                    };

                    if !messages.is_empty() {
                        let mut engine = session.engine_write().await;
                        engine.set_messages(messages);
                        engine.load_token_baseline(&rid).await;
                        engine.seed_session_memory(&old_summary);

                        eprintln!(
                            "Resumed session {} ({} entries → {} messages)",
                            rid,
                            entry_count,
                            engine.get_messages().len()
                        );
                        resumed = true;
                    }
                }
                Err(e) => eprintln!("Failed to resume session {rid}: {e}"),
            }
        }
    }
    resumed
}

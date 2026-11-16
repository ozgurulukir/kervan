//! IPC connection lifecycle handlers: `initialize` handshake, session history
//! restoration, and last-client disconnect cleanup.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::engine::cross_session_db::{CrossSessionDb, SessionIndex};
use crate::engine::evolution::EvolutionEngine;
use crate::engine::session_memory::SessionMemory;
use crate::engine::shared_session::{ClientId, SessionRegistry, SharedSession};
use crate::engine::telemetry::collector::TelemetryCollector;
use crate::engine::transcript::{
    find_latest_session_for_cwd, rebuild_messages_from_transcript,
    rebuild_messages_from_transcript_limited, TranscriptWriter,
};
use crate::engine::user_profile::{SessionStats, UserProfileManager};
use crate::ipc::protocol::{
    JsonRpcMessage, JsonRpcRequest, RequestId, IPC_PROTOCOL_VERSION, JSONRPC_INVALID_PARAMS,
    JSONRPC_INVALID_REQUEST,
};
use crate::ipc::router::{parse_client_method, ClientMethod};
use crate::ipc::server::{IpcConnection, IpcError};
use crate::models::message::{ContentBlock, Message, MessageContent, SystemSubtype};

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

/// Validate that the first non-recovery request is a compatible `initialize`
/// handshake. Returns `None` after sending the error response on failure.
pub async fn lc_validate_initialize(
    conn: &mut IpcConnection,
    init_request: JsonRpcRequest,
    init_method: ClientMethod,
) -> Option<(RequestId, PathBuf, Option<String>, Option<String>)> {
    let init_id = init_request.id.clone();
    let (
        init_cwd,
        init_model,
        init_resume_session_id,
        init_shared_session_id,
        init_protocol_version,
    ) = match init_method {
        ClientMethod::Initialize {
            cwd: c,
            model: m,
            protocol_version: p,
            resume_session_id: r,
            shared_session_id: s,
            ..
        } => (c, m, r, s, p),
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

    if let Some(protocol_version) = init_protocol_version {
        if protocol_version != IPC_PROTOCOL_VERSION {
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

    Some((init_id, init_cwd, init_model, init_shared_session_id))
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

/// Dependencies required when cleaning up the last client of a shared session.
pub struct SessionCloseDeps<'a> {
    pub session_registry: &'a Arc<SessionRegistry>,
    pub evolution_engine: &'a Arc<EvolutionEngine>,
    pub user_profile: &'a Arc<UserProfileManager>,
    pub telemetry: Option<&'a Arc<TelemetryCollector>>,
}

/// Handle client disconnect for the last client of a shared session:
/// session-close evolution hook, heuristic session memory, final persistence,
/// and session removal.
pub async fn lc_session_close(
    deps: SessionCloseDeps<'_>,
    session: &Arc<SharedSession>,
    client_id: ClientId,
    session_id: &str,
    hook_cwd: &str,
) {
    let is_last = session.remove_client(client_id).await;
    let cleanup_guard = if is_last {
        deps.session_registry
            .acquire_last_client_cleanup(session_id, session)
            .await
    } else {
        None
    };
    if is_last && cleanup_guard.is_some() {
        {
            let engine = session.engine_read().await;
            let messages = engine.get_messages();
            let usage = engine.get_usage().clone();
            let model = engine.get_model().to_string();
            let messages_clone = messages.to_vec();
            drop(engine);

            let duration_secs = if let [first, .., last] = messages_clone.as_slice() {
                let first_ts = &first.timestamp;
                let last_ts = &last.timestamp;
                (|| -> Option<u64> {
                    let t1 = chrono::DateTime::parse_from_rfc3339(first_ts).ok()?;
                    let t2 = chrono::DateTime::parse_from_rfc3339(last_ts).ok()?;
                    Some((t2 - t1).num_seconds().max(0) as u64)
                })()
                .unwrap_or(0)
            } else {
                0
            };

            let estimated_cost = (usage.input_tokens as f64 * 3.0e-6)
                + (usage.output_tokens as f64 * 15.0e-6)
                + (usage.cache_read_input_tokens.unwrap_or(0) as f64 * 0.3e-6);

            {
                let engine = session.engine_read().await;
                if let Some(ref sm) = engine.get_session_memory() {
                    if !sm.is_available() && messages_clone.len() >= 4 {
                        eprintln!(
                            "Session close: generating heuristic session memory ({} messages)",
                            messages_clone.len()
                        );

                        let mut summary_parts = vec!["# Session Summary".to_string()];
                        let mut task_descriptions = Vec::new();
                        for msg in &messages_clone {
                            if let MessageContent::User { message, .. } = &msg.content {
                                if let serde_json::Value::String(s) = &message.content {
                                    let first_line = s.lines().next().unwrap_or("");
                                    if !first_line.is_empty() && first_line.len() < 200 {
                                        task_descriptions.push(first_line.to_string());
                                    }
                                }
                            }
                        }

                        if !task_descriptions.is_empty() {
                            summary_parts.push("## Tasks Discussed".to_string());
                            for (i, task) in task_descriptions.iter().take(20).enumerate() {
                                summary_parts.push(format!("{}. {}", i + 1, task));
                            }
                        }

                        summary_parts.push(format!(
                            "\n## Stats\n- Messages: {}\n- Duration: {}s\n- Cost: ${:.4}",
                            messages_clone.len(),
                            duration_secs,
                            estimated_cost
                        ));

                        let summary = summary_parts.join("\n");
                        sm.update(summary);
                        eprintln!("Session memory saved on close ({} chars)", sm.get().len());
                    }
                }
            }

            deps.evolution_engine
                .on_session_close(
                    session_id,
                    hook_cwd,
                    &model,
                    &messages_clone,
                    &usage,
                    estimated_cost,
                    duration_secs,
                )
                .await;

            {
                use std::collections::BTreeMap;
                let mut turns = 0u64;
                let mut tool_counts: BTreeMap<String, u32> = BTreeMap::new();
                for msg in &messages_clone {
                    match &msg.content {
                        MessageContent::User { is_meta, .. } if !*is_meta => turns += 1,
                        MessageContent::Assistant { message, .. } => {
                            for block in &message.content {
                                if let ContentBlock::ToolUse { name, .. } = block {
                                    *tool_counts.entry(name.clone()).or_insert(0) += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                let tools_total: u32 = tool_counts.values().sum();
                deps.user_profile.merge_session_stats(&SessionStats {
                    turns,
                    cost_usd: estimated_cost,
                    tools_used: tool_counts.into_iter().collect(),
                    duration_secs: duration_secs as f64,
                    task_types: Vec::new(),
                });
                deps.user_profile.save();

                if let Some(telemetry) = deps.telemetry {
                    let now = chrono::Utc::now().timestamp();
                    let total_tokens = usage.input_tokens + usage.output_tokens;
                    if let Err(e) = telemetry.record_session(
                        session_id,
                        now - duration_secs as i64,
                        now,
                        turns,
                        total_tokens,
                        estimated_cost,
                        tools_total as u64,
                        0,
                    ) {
                        eprintln!("Telemetry record_session failed: {e}");
                    }
                }

                let now_rfc3339 = chrono::Utc::now().to_rfc3339();
                let started_rfc3339 = (chrono::Utc::now()
                    - chrono::Duration::seconds(duration_secs as i64))
                .to_rfc3339();
                if let Ok(db) = CrossSessionDb::new() {
                    let summary = SessionIndex {
                        id: session_id.to_string(),
                        cwd: hook_cwd.to_string(),
                        model,
                        started_at: started_rfc3339,
                        ended_at: now_rfc3339,
                        turn_count: turns as i32,
                        cost_usd: estimated_cost,
                    };
                    if let Err(e) = db.index_session(summary) {
                        eprintln!("[cross-session] WARNING: session summary not indexed: {e}");
                    }
                }
            }
        }

        match deps.session_registry.persist_session(session_id).await {
            Ok(()) => {
                if session_id != "home" {
                    deps.session_registry
                        .remove_after_last_client_cleanup(session_id)
                        .await;
                    eprintln!(
                        "Shared session '{session_id}' removed (last client disconnected)"
                    );
                } else {
                    eprintln!(
                        "Home session 'home' persisted and kept resident in memory (persistent)"
                    );
                }
            }
            Err(error) => eprintln!(
                "[daemon] WARNING: keeping session '{session_id}' in memory because final persistence failed: {error}"
            ),
        }
    }
}

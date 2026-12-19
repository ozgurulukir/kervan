//! Last-client disconnect cleanup for IPC shared sessions.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::cross_session_db::{CrossSessionDb, SessionIndex};
use crate::engine::evolution::EvolutionEngine;
use crate::engine::shared_session::{ClientId, SessionRegistry, SharedSession};
use crate::engine::telemetry::collector::TelemetryCollector;
use crate::models::message::{ContentBlock, Message, MessageContent, Usage};

/// Total tokens for session telemetry. Cache buckets are disjoint from
/// `input_tokens`, so they must be added explicitly or cached tokens vanish
/// from the recorded session total (#1196).
fn total_session_tokens(usage: &Usage) -> u64 {
    usage
        .input_tokens
        .saturating_add(usage.output_tokens)
        .saturating_add(usage.cache_creation_input_tokens.unwrap_or(0))
        .saturating_add(usage.cache_read_input_tokens.unwrap_or(0))
}

/// Dependencies required when cleaning up the last client of a shared session.
pub struct SessionCloseDeps<'a> {
    pub session_registry: &'a Arc<SessionRegistry>,
    pub evolution_engine: &'a Arc<EvolutionEngine>,
    pub telemetry: Option<&'a Arc<TelemetryCollector>>,
    /// Optional injected cross-session index path. `None` uses the daemon
    /// default; hermetic tests pass a tempdir path so no real `~/.kervan` is
    /// touched (#605).
    pub cross_session_db_path: Option<PathBuf>,
}

/// Build the heuristic session summary used when no LLM-generated session
/// memory is available. Pure — no I/O — so it can be tested directly (#605).
pub fn build_heuristic_session_summary(
    messages: &[Message],
    duration_secs: u64,
    estimated_cost: f64,
) -> String {
    let mut summary_parts = vec!["# Session Summary".to_string()];
    let mut task_descriptions = Vec::new();
    for msg in messages {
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
        messages.len(),
        duration_secs,
        estimated_cost
    ));
    summary_parts.join("\n")
}

/// Count non-meta user turns and tool uses. Returns `(turns, per-tool counts,
/// total tool uses)`. Pure — no I/O — so it can be tested directly (#605).
pub fn count_session_activity(messages: &[Message]) -> (u64, BTreeMap<String, u32>, u32) {
    let mut turns = 0u64;
    let mut tool_counts: BTreeMap<String, u32> = BTreeMap::new();
    for msg in messages {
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
    (turns, tool_counts, tools_total)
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
                        crate::log_lifecycle!(
                            info,
                            session_id = %session_id,
                            client_id = client_id,
                            cwd = %hook_cwd,
                            "Session close: generating heuristic session memory ({} messages)",
                            messages_clone.len()
                        );

                        let summary = build_heuristic_session_summary(
                            &messages_clone,
                            duration_secs,
                            estimated_cost,
                        );
                        sm.update(summary).await;
                        crate::log_lifecycle!(
                            info,
                            session_id = %session_id,
                            client_id = client_id,
                            cwd = %hook_cwd,
                            "Session memory saved on close ({} chars)",
                            sm.get().len()
                        );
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
                let (turns, _, tools_total) = count_session_activity(&messages_clone);

                if let Some(telemetry) = deps.telemetry {
                    let now = chrono::Utc::now().timestamp();
                    let total_tokens = total_session_tokens(&usage);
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
                        crate::log_lifecycle!(
                            warn,
                            session_id = %session_id,
                            client_id = client_id,
                            cwd = %hook_cwd,
                            "Telemetry record_session failed: {e}"
                        );
                    }
                }

                let now_rfc3339 = chrono::Utc::now().to_rfc3339();
                let started_rfc3339 = (chrono::Utc::now()
                    - chrono::Duration::seconds(duration_secs as i64))
                .to_rfc3339();
                let db_result = match &deps.cross_session_db_path {
                    Some(path) => CrossSessionDb::with_path(path),
                    None => CrossSessionDb::new(),
                };
                if let Ok(db) = db_result {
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
                        crate::log_lifecycle!(
                            warn,
                            session_id = %session_id,
                            client_id = client_id,
                            cwd = %hook_cwd,
                            "[cross-session] WARNING: session summary not indexed: {e}"
                        );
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
                    crate::log_lifecycle!(
                        info,
                        session_id = %session_id,
                        client_id = client_id,
                        cwd = %hook_cwd,
                        "Shared session '{session_id}' removed (last client disconnected)"
                    );
                } else {
                    crate::log_lifecycle!(
                        info,
                        session_id = %session_id,
                        client_id = client_id,
                        cwd = %hook_cwd,
                        "Home session 'home' persisted and kept resident in memory (persistent)"
                    );
                }
            }
            Err(error) => crate::log_lifecycle!(
                warn,
                session_id = %session_id,
                client_id = client_id,
                cwd = %hook_cwd,
                "[daemon] WARNING: keeping session '{session_id}' in memory because final persistence failed: {error}"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_total_includes_disjoint_cache_buckets() {
        let usage = Usage {
            input_tokens: 40,
            output_tokens: 30,
            cache_creation_input_tokens: Some(7),
            cache_read_input_tokens: Some(80),
        };
        assert_eq!(total_session_tokens(&usage), 157);
    }
}

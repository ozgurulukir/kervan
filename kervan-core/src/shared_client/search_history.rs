use std::sync::Arc;

use kervan_core::engine;
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedSession;

pub(super) async fn scm_search_history(
    session: &Arc<SharedSession>,
    writer: WriterRef<'_>,
    id: RequestId,
    query: String,
    max_results: usize,
) {
    let db = engine::cross_session_db::CrossSessionDb::new();
    scm_search_history_with_db(session, writer, id, query, max_results, db).await;
}

/// Core `searchHistory` handler with an injected `CrossSessionDb` seam so tests
/// stay hermetic without mutating process-global home env vars.
pub(super) async fn scm_search_history_with_db(
    session: &Arc<SharedSession>,
    writer: WriterRef<'_>,
    id: RequestId,
    query: String,
    max_results: usize,
    db: Result<engine::cross_session_db::CrossSessionDb, String>,
) {
    // Search across all sessions using CrossSessionDb (FTS5)
    let mut results: Vec<serde_json::Value> = Vec::new();
    match db {
        Ok(db) => {
            let hits = db.search_with_context(&query, max_results);
            for hit in hits {
                results.push(serde_json::json!({
                    "snippet": hit.snippet,
                    "timestamp": hit.timestamp,
                    "session_id": hit.session_id,
                    "cwd": hit.cwd,
                    "rank": hit.rank,
                }));
            }
        }
        Err(e) => {
            kervan_core::log_lifecycle!(
                warn,
                "CrossSessionDb error: {}, falling back to in-memory search",
                e
            );
            // Fallback: search current session only
            let engine = session.engine_read().await;
            let messages = engine.get_messages();
            let query_lower = query.to_lowercase();
            for m in messages.iter().rev() {
                if results.len() >= max_results {
                    break;
                }
                let (role, text) = match &m.content {
                    crate::models::message::MessageContent::User { message, .. } => {
                        let t = match &message.content {
                            serde_json::Value::String(s) => s.clone(),
                            serde_json::Value::Array(arr) => arr
                                .iter()
                                .filter_map(|b| {
                                    b.get("text").and_then(|t| t.as_str()).map(String::from)
                                })
                                .collect::<Vec<_>>()
                                .join(" "),
                            _ => String::new(),
                        };
                        ("user", t)
                    }
                    crate::models::message::MessageContent::Assistant { message, .. } => {
                        let t: String = message
                            .content
                            .iter()
                            .filter_map(|b| match b {
                                crate::models::message::ContentBlock::Text { text } => {
                                    Some(text.clone())
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        ("assistant", t)
                    }
                    _ => continue,
                };
                if text.to_lowercase().contains(&query_lower) {
                    let lower = text.to_lowercase();
                    let idx = lower.find(&query_lower).unwrap_or(0);
                    // Byte offsets from the lowercased copy can land
                    // mid-character in the original (multibyte text,
                    // case-expanding lowercase) — clamp to boundaries.
                    let mut start = idx.saturating_sub(50);
                    while start > 0 && !text.is_char_boundary(start) {
                        start -= 1;
                    }
                    let mut end = (idx + query.len() + 100).min(text.len());
                    while end < text.len() && !text.is_char_boundary(end) {
                        end += 1;
                    }
                    let snippet = &text[start..end];
                    results.push(serde_json::json!({
                        "role": role,
                        "text": text.chars().take(200).collect::<String>(),
                        "snippet": snippet,
                        "timestamp": m.timestamp,
                    }));
                }
            }
        }
    }

    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "results": results,
                    "count": results.len(),
                    "query": query,
                }),
            )
            .await,
    );
}

#[cfg(test)]
#[path = "search_history_tests.rs"]
mod tests;

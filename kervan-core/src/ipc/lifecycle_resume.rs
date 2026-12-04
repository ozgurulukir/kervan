//! IPC session history restoration during `initialize` (#801 split).

use std::path::Path;
use std::sync::Arc;

use crate::engine::session_memory::SessionMemory;
use crate::engine::shared_session::SharedSession;
use crate::engine::transcript::{
    find_latest_session_for_cwd, rebuild_messages_from_transcript,
    rebuild_messages_from_transcript_limited, TranscriptWriter,
};
use crate::models::message::{Message, MessageContent, SystemSubtype};

/// Restore session history for a shared session: snapshot-first, legacy
/// transcript fallback. Returns the final `resumed` flag.
pub async fn lc_restore_session_history(
    session: &Arc<SharedSession>,
    is_new: bool,
    mut resumed: bool,
    archived: bool,
    work_cwd: &Path,
    session_id: &str,
) -> bool {
    // An archived id must not adopt another same-surface transcript.
    if archived {
        return false;
    }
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
                        crate::log_lifecycle!(
                            info,
                            session_id = %rid,
                            "Session resume: loading pre-written summary + {} recent entries (of {} total)",
                            tail_size,
                            entry_count
                        );
                        rebuild_messages_from_transcript_limited(
                            &entries,
                            tail_size,
                            Some(&old_summary),
                        )
                    } else if entry_count <= 400 {
                        crate::log_lifecycle!(
                            info,
                            session_id = %rid,
                            "Session resume: small session ({} entries), rebuilding all",
                            entry_count
                        );
                        rebuild_messages_from_transcript(&entries)
                    } else {
                        let tail_size = 200.min(entry_count);
                        crate::log_lifecycle!(
                            warn,
                            session_id = %rid,
                            "WARNING: Large session ({} entries) with no pre-written summary. \
                             Loading only last {} entries. Context from earlier turns may be lost. \
                             (Summary will be generated during this session for next time.)",
                            entry_count,
                            tail_size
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
                        engine.seed_session_memory(&old_summary).await;

                        crate::log_lifecycle!(
                            info,
                            session_id = %rid,
                            cwd = %cwd_str_for_resume,
                            "Resumed session {} ({} entries → {} messages)",
                            rid,
                            entry_count,
                            engine.get_messages().len()
                        );
                        resumed = true;
                    }
                }
                Err(e) => {
                    crate::log_lifecycle!(warn, session_id = %rid, "Failed to resume session {rid}: {e}")
                }
            }
        }
    }
    resumed
}

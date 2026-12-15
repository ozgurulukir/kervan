use super::{
    estimate_tokens, estimate_tokens_str, format_messages_for_summary, CompactResult, EngineError,
    QueryEngine,
};
use crate::engine::compact::pre_query::{CompactPlan, EMERGENCY_TAIL_KEEP};
use crate::engine::compact::{
    adjust_compact_split, session_memory_compact_with_budget, token_aware_compact_split,
    DEFAULT_KEEP_RECENT,
};
use crate::models::message::{Message, MessageContent};
use tracing::{debug, info, warn};

impl QueryEngine {
    /// Execute context compaction and persist the compacted history.
    ///
    /// Uses the shared token-aware split (retains up to `DEFAULT_KEEP_RECENT`
    /// messages unless over budget, never splitting a tool_use/tool_result
    /// pair) and only succeeds when the estimated token count strictly drops.
    pub async fn compact(&mut self) -> Result<CompactResult, EngineError> {
        let result = self.compact_inner().await?;
        crate::engine::transcript_persist::persist_compacted_transcript(
            self.config.session_id.as_deref(),
            self.config.services.sessions_dir.as_deref(),
            &self.messages,
        )
        .await;
        Ok(result)
    }

    async fn compact_inner(&mut self) -> Result<CompactResult, EngineError> {
        let tokens_before = estimate_tokens(&self.messages);
        // Use the same calibrated TokenCounter estimate that drives
        // budget_status/should_compact instead of a fresh chars/4 count.
        let over_budget = {
            let counter = self.token_counter.lock().await;
            let est = counter.current_estimate(&self.messages);
            counter.should_compact_given(est)
        };
        let split = token_aware_compact_split(&self.messages, DEFAULT_KEEP_RECENT, over_budget);
        if split == 0 || split >= self.messages.len() {
            return Err(EngineError {
                code: "compact_no_progress".to_string(),
                message: "Compaction made no progress: no old messages to summarize".to_string(),
                details: None,
            });
        }

        let old_messages = &self.messages[..split];
        let recent_messages = self.messages[split..].to_vec();

        // Build a summarisation prompt from the old messages (truncate to avoid exceeding API limits)
        let raw_summary = format_messages_for_summary(old_messages);
        let max_summary_chars: usize = 60_000; // ~15k tokens, safe for most APIs
        let truncated_summary = if raw_summary.len() > max_summary_chars {
            format!(
                "{}...\n\n[Conversation truncated, {} total chars]",
                raw_summary
                    .chars()
                    .take(max_summary_chars)
                    .collect::<String>(),
                raw_summary.len()
            )
        } else {
            raw_summary
        };
        let summary_prompt = format!(
            "Summarize the following conversation history concisely, \
             preserving key context, decisions, and file changes:\n\n{}",
            truncated_summary
        );

        // Call the API (non-streaming) to produce a summary.
        // If the API call fails (e.g. 500, context too large), fall back to simple truncation.
        let summary = match self.call_api_for_summary(&summary_prompt).await {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    "Compact: summary API failed ({}), falling back to truncation",
                    e.message
                );
                // Fallback: just use a brief note instead of a real summary
                format!(
                    "[Previous conversation ({} messages) was truncated due to context limits]",
                    old_messages.len()
                )
            }
        };

        let summary_token_count = estimate_tokens_str(&summary);

        // Build the compact boundary message
        let boundary = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::System {
                subtype: crate::models::message::SystemSubtype::CompactBoundary,
                content: summary,
            },
        };

        // Replace messages: boundary + recent, only when tokens actually drop.
        let mut candidate = Vec::with_capacity(recent_messages.len() + 1);
        candidate.push(boundary);
        candidate.extend(recent_messages);

        let tokens_after = estimate_tokens(&candidate);
        if tokens_after >= tokens_before {
            return Err(EngineError {
                code: "compact_no_progress".to_string(),
                message: format!(
                    "Compaction made no progress: estimated tokens did not drop ({} -> {})",
                    tokens_before, tokens_after
                ),
                details: None,
            });
        }
        self.messages = candidate;

        if let Some(ref sm) = self.config.session_memory {
            sm.set_message_count(self.messages.len());
        }

        Ok(CompactResult {
            tokens_saved: tokens_before.saturating_sub(tokens_after),
            summary_tokens: summary_token_count,
            tokens_before,
            tokens_after,
        })
    }

    /// Execute a pre-query compaction plan (#964); returns whether the
    /// history changed. A failed API compact increments
    /// `compact_fail_count`; a no-op session-memory result deliberately
    /// does not fall through to the tail-trim.
    pub(super) async fn execute_pre_query_compact(
        &mut self,
        plan: CompactPlan,
        token_estimate: u64,
    ) -> bool {
        let msg_count = self.messages.len();
        let changed = match plan {
            CompactPlan::Skip => false,
            CompactPlan::Compact => {
                debug!(
                    "Pre-query auto-compact ({} messages, {} tokens)",
                    msg_count, token_estimate
                );
                match self.compact_inner().await {
                    Ok(result) => {
                        info!(
                            "Auto-compact: {} -> {} tokens (saved {})",
                            result.tokens_before, result.tokens_after, result.tokens_saved
                        );
                        self.compact_fail_count = 0;
                        true
                    }
                    Err(e) => {
                        warn!("Auto-compact failed: {}, continuing anyway", e.message);
                        self.compact_fail_count += 1;
                        false
                    }
                }
            }
            CompactPlan::SessionMemory => {
                // Too many messages for an API compact (e.g. Tier-3 resume
                // loaded thousands) — session_memory needs no API call.
                debug!(
                    "Pre-query: {} messages is too many for API compact, trying session_memory_compact",
                    msg_count
                );
                if let Some(ref sm) = self.config.session_memory {
                    if !sm.is_available() {
                        return false;
                    }
                    let mut msgs = self.messages.to_vec();
                    if session_memory_compact_with_budget(&mut msgs, &sm.get(), true) {
                        self.messages = msgs;
                        sm.set_message_count(self.messages.len());
                        info!(
                            "Session-memory compact applied ({} messages remaining)",
                            self.messages.len()
                        );
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            CompactPlan::TailTrim => {
                // Last resort: keep only the most recent messages. The
                // planner only routes here above the API cap, but a
                // hand-built plan on a short history must stay a no-op.
                if msg_count <= EMERGENCY_TAIL_KEEP {
                    return false;
                }
                let raw_cut = msg_count.saturating_sub(EMERGENCY_TAIL_KEEP);
                // Shared split boundary: never start the retained window on a
                // tool_result whose tool_use was trimmed away (#750).
                let split = adjust_compact_split(&self.messages, raw_cut);
                if split == 0 || split >= msg_count {
                    return false;
                }
                let tokens_before = estimate_tokens(&self.messages);
                let tail: Vec<_> = self.messages[split..].to_vec();
                let tokens_after = estimate_tokens(&tail);
                if tokens_after >= tokens_before {
                    return false;
                }
                if self.config.session_memory.is_some() {
                    warn!(
                        "Emergency tail-trim: {} → {} messages",
                        msg_count,
                        tail.len()
                    );
                } else {
                    warn!(
                        "Emergency tail-trim (no session_memory): {} → {} messages",
                        msg_count,
                        tail.len()
                    );
                }
                self.messages = tail;
                if let Some(ref sm) = self.config.session_memory {
                    sm.set_message_count(self.messages.len());
                }
                true
            }
        };
        if changed {
            // The just-pushed user prompt is appended by the query loop when it
            // opens the transcript; persist everything before it to avoid a
            // duplicate first entry after compaction (#1171).
            let len = self.messages.len();
            let end = match self.messages.last().map(|message| &message.content) {
                Some(MessageContent::User { .. }) => len.saturating_sub(1),
                _ => len,
            };
            crate::engine::transcript_persist::persist_compacted_transcript(
                self.config.session_id.as_deref(),
                self.config.services.sessions_dir.as_deref(),
                &self.messages[..end],
            )
            .await;
        }
        changed
    }
}

#[cfg(test)]
#[path = "compact_ops_tests.rs"]
mod tests;

//! Accurate token counting via tiktoken + API calibration.
//!
//! Replaces the crude `chars / 4` estimator with a hybrid strategy:
//! 1. After each API call, the real `usage.input_tokens` is captured as a baseline.
//! 2. For subsequent estimates before the next API call, we use that baseline plus
//!    a tiktoken-based count of only the messages appended since.
//!
//! This keeps estimates accurate to within a single turn, vs the 4-8× error
//! that `chars / 4` produces on CJK-heavy contexts.

use crate::models::message::{Message, MessageContent};
use std::path::PathBuf;

/// Persisted token counter state for fast startup recovery.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct TokenBaseline {
    pub last_known_input_tokens: u64,
    pub last_known_message_count: usize,
}

/// Tracks input-token usage per session, calibrated against real API responses.
#[derive(Clone, Debug)]
pub struct TokenCounter {
    /// Last known input token count from API (authoritative).
    last_known_input_tokens: Option<u64>,
    /// Message count at the time `last_known_input_tokens` was captured.
    last_known_message_count: usize,
    /// Auto-compact threshold as fraction of `context_window` (e.g. 0.7 = 70%).
    threshold_ratio: f64,
    /// Model's context window size in tokens (e.g. 200_000 for Claude).
    context_window: u64,
}

impl TokenCounter {
    /// Creates a new counter with no calibration baseline yet.
    pub fn new(context_window: u64, threshold_ratio: f64) -> Self {
        Self {
            last_known_input_tokens: None,
            last_known_message_count: 0,
            threshold_ratio,
            context_window,
        }
    }

    /// Flatten a message's content to plain text for tokenisation.
    /// Assistant messages are serialised as JSON so that tool_use blocks and
    /// tool args contribute their characters; user messages that are strings
    /// are passed through; system messages return their content verbatim.
    pub(crate) fn extract_text(msg: &Message) -> String {
        match &msg.content {
            MessageContent::User { message, .. } => {
                // User content is a JSON value — could be a string or a list
                // of content blocks (tool_results). Serialise either way.
                if let Some(s) = message.content.as_str() {
                    s.to_string()
                } else {
                    message.content.to_string()
                }
            }
            MessageContent::Assistant { message, .. } => {
                serde_json::to_string(&message.content).unwrap_or_default()
            }
            MessageContent::System { content, .. } => content.clone(),
            MessageContent::Progress { .. } => String::new(),
        }
    }

    /// Count tokens in a text string using the cl100k_base BPE tokeniser.
    /// cl100k is the tokeniser used by gpt-4/gpt-3.5. For Claude it over-counts
    /// by ~5-10%, which is still an order of magnitude more accurate than the
    /// previous `chars / 4` heuristic (which undercounted Chinese by 4-8×).
    /// Falls back to a `chars * 3 / 4` estimate if the tokeniser fails to load.
    pub fn count_text_tokens(text: &str) -> u64 {
        static BPE: std::sync::OnceLock<Option<tiktoken_rs::CoreBPE>> = std::sync::OnceLock::new();
        let bpe = BPE.get_or_init(|| tiktoken_rs::cl100k_base().ok());
        match bpe {
            Some(bpe) => bpe.encode_with_special_tokens(text).len() as u64,
            None => (text.chars().count() as u64).saturating_mul(3) / 4,
        }
    }

    /// Called after each API response to anchor the counter to a known value.
    /// `api_input_tokens` is the `usage.input_tokens` field from the response;
    /// `message_count_at_call` is `messages.len()` *at the moment that call
    /// was made* (i.e. before the assistant reply was appended).
    pub fn calibrate(&mut self, api_input_tokens: u64, message_count_at_call: usize) {
        self.last_known_input_tokens = Some(api_input_tokens);
        self.last_known_message_count = message_count_at_call;
    }

    /// Estimate the total input tokens for the given message list.
    /// Uses the most recent API baseline + tiktoken delta for messages added
    /// since that baseline. Without any baseline yet, falls back to full
    /// tiktoken-counting the entire message list.
    pub fn estimate(&self, messages: &[Message]) -> u64 {
        match self.last_known_input_tokens {
            Some(baseline) if messages.len() >= self.last_known_message_count => {
                let delta: u64 = messages[self.last_known_message_count..]
                    .iter()
                    .map(|m| Self::count_text_tokens(&Self::extract_text(m)))
                    .sum();
                baseline + delta
            }
            _ => messages
                .iter()
                .map(|m| Self::count_text_tokens(&Self::extract_text(m)))
                .sum(),
        }
    }

    /// Convenience accessor for the current estimate (matches API used elsewhere).
    pub fn current_estimate(&self, messages: &[Message]) -> u64 {
        self.estimate(messages)
    }

    /// Returns true when the estimated input tokens exceed
    /// `context_window * threshold_ratio` — the signal to auto-compact.
    pub fn should_compact(&self, messages: &[Message]) -> bool {
        let est = self.estimate(messages);
        self.should_compact_given(est)
    }

    /// Returns true when the given pre-computed estimate exceeds the compact threshold.
    /// Avoids redundant `estimate()` calls when the value is already known.
    pub fn should_compact_given(&self, est: u64) -> bool {
        let threshold = (self.context_window as f64 * self.threshold_ratio) as u64;
        est > threshold
    }

    // ── Multi-level budget management ──────────────────────────────────

    /// Effective window = context_window − summary_output_reserve − compact_buffer.
    /// Reserves 20K tokens for the compact summary output and 13K as a
    /// buffer so we never right up against the hard limit.
    pub fn effective_window(&self) -> u64 {
        self.context_window.saturating_sub(33_000)
    }

    /// Warning threshold — roughly 20K tokens below the effective window.
    pub fn warning_threshold(&self) -> u64 {
        self.effective_window().saturating_sub(20_000)
    }

    /// Blocking threshold — roughly 3K tokens below the effective window.
    /// At this point we MUST compact before the next API call.
    pub fn blocking_threshold(&self) -> u64 {
        self.effective_window().saturating_sub(3_000)
    }

    /// Compact threshold (the original threshold_ratio-based level).
    pub fn compact_threshold(&self) -> u64 {
        (self.context_window as f64 * self.threshold_ratio) as u64
    }

    /// Return the current budget status for the given message list.
    pub fn budget_status(&self, messages: &[Message]) -> BudgetStatus {
        let est = self.estimate(messages);
        self.budget_status_given(est)
    }

    /// Return the budget status for a pre-computed estimate.
    /// Avoids redundant `estimate()` calls when the value is already known.
    pub fn budget_status_given(&self, est: u64) -> BudgetStatus {
        if est > self.blocking_threshold() {
            BudgetStatus::Blocking
        } else if est > self.warning_threshold() {
            BudgetStatus::Warning
        } else if est > self.compact_threshold() {
            BudgetStatus::Compact
        } else {
            BudgetStatus::Normal
        }
    }

    // ── Baseline persistence ─────────────────────────────────────────

    /// Persist the current calibration state to disk for fast recovery.
    ///
    /// Writes to `~/.kervan/sessions/{session_id}.baseline.json` via a unique
    /// temp file plus atomic rename, and awaits the write so shutdown cannot
    /// drop a pending baseline and readers never observe a torn file.
    /// No-op if no calibration has been performed yet.
    pub async fn save_baseline(&self, session_id: &str) {
        if let Some(tokens) = self.last_known_input_tokens {
            let baseline = TokenBaseline {
                last_known_input_tokens: tokens,
                last_known_message_count: self.last_known_message_count,
            };
            if let Some(path) = Self::baseline_path(session_id) {
                if let Ok(data) = serde_json::to_string(&baseline) {
                    // Reuse the canonical atomic writer (unique temp + rename,
                    // symlink checks, secure perms) on the blocking pool and
                    // await it so a shutdown cannot drop the baseline.
                    let result = tokio::task::spawn_blocking(move || {
                        crate::engine::session_persistence::atomic_write(&path, &data)
                    })
                    .await;
                    if let Err(error) = result {
                        crate::log_lifecycle!(
                            warn,
                            "[token-counter] WARNING: baseline persistence task failed: {error}"
                        );
                    }
                }
            }
        }
    }

    /// Load a persisted baseline for the given session.
    /// Returns `None` if no baseline file exists or it is invalid.
    pub fn load_baseline(session_id: &str) -> Option<TokenBaseline> {
        let path = Self::baseline_path(session_id)?;
        let data = std::fs::read_to_string(&path).ok()?;
        serde_json::from_str(&data).ok()
    }

    /// Restore calibration state from a previously saved baseline.
    pub fn apply_baseline(&mut self, baseline: TokenBaseline) {
        self.last_known_input_tokens = Some(baseline.last_known_input_tokens);
        self.last_known_message_count = baseline.last_known_message_count;
    }

    /// Return the path for a session's baseline file, or `None` when no state
    /// root resolves — the counter then calibrates from scratch instead of
    /// reading/writing a baseline under `/tmp` or `./.kervan` (#669).
    fn baseline_path(session_id: &str) -> Option<PathBuf> {
        let sessions_dir = crate::engine::session_persistence::default_sessions_dir()?;
        crate::engine::session_persistence::session_artifact_path(
            &sessions_dir,
            session_id,
            "baseline.json",
        )
        .ok()
    }
}

/// Multi-level token budget status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetStatus {
    /// Well within limits.
    Normal,
    /// Above the compact threshold — consider pre-emptive compaction.
    Compact,
    /// Approaching the limit — compact soon.
    Warning,
    /// At or past the effective limit — must compact before next API call.
    Blocking,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::message::{ApiUserMessage, Message, MessageContent};

    fn user_msg(text: &str) -> Message {
        Message {
            uuid: "u1".to_string(),
            timestamp: "2025-01-01T00:00:00Z".to_string(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: serde_json::json!(text),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    #[test]
    fn test_new_counter_has_no_baseline() {
        let c = TokenCounter::new(200_000, 0.7);
        assert!(c.last_known_input_tokens.is_none());
        assert_eq!(c.last_known_message_count, 0);
    }

    #[test]
    fn test_extract_text_from_user_message() {
        let msg = user_msg("Hello world");
        let text = TokenCounter::extract_text(&msg);
        assert!(text.contains("Hello world"), "got: {}", text);
    }

    #[test]
    fn test_count_text_tokens_chinese() {
        // chars/4 would say "你好世界" ≈ 1. Tiktoken says 4-10.
        let n = TokenCounter::count_text_tokens("你好世界");
        assert!((4..=10).contains(&n), "got {}", n);
    }

    #[test]
    fn test_count_text_tokens_english() {
        // "Hello world" is 2 tokens in cl100k BPE.
        let n = TokenCounter::count_text_tokens("Hello world");
        assert_eq!(n, 2);
    }

    #[test]
    fn test_estimate_no_baseline_uses_full_tiktoken() {
        let c = TokenCounter::new(200_000, 0.7);
        let msgs = vec![user_msg("Hello world")];
        let est = c.estimate(&msgs);
        // No baseline → full count from scratch.
        // "Hello world" JSON-serialized ≈ 4 tokens; small upper bound.
        assert!((2..100).contains(&est), "got {}", est);
    }

    #[test]
    fn test_estimate_with_baseline_adds_delta() {
        let mut c = TokenCounter::new(200_000, 0.7);
        c.calibrate(12_000, 5); // API said 12k tokens at message #5
        let msgs: Vec<Message> = (0..7).map(|i| user_msg(&format!("msg {}", i))).collect();
        // 7 messages, baseline covers first 5, estimate adds messages 5 & 6
        let est = c.estimate(&msgs);
        assert!(est > 12_000, "must exceed baseline, got {}", est);
        assert!(est < 13_000, "delta should be tiny, got {}", est);
    }

    #[test]
    fn test_should_compact_triggers_at_threshold() {
        let mut c = TokenCounter::new(200_000, 0.7);
        c.calibrate(150_000, 0);
        // 150k > 200k * 0.7 = 140k → should compact
        assert!(c.should_compact(&[]));
    }

    #[test]
    fn test_should_compact_false_below_threshold() {
        let mut c = TokenCounter::new(200_000, 0.7);
        c.calibrate(100_000, 0);
        // 100k < 140k → no compact
        assert!(!c.should_compact(&[]));
    }
}

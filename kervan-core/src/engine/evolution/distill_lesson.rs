//! Model, prompt, and parsing helpers for trajectory → `Experience` distillation (#1364).
//!
//! Split out of [`super::distill`] to keep both modules within the file-length
//! ratchet. The prompt is tail-capped and the model response is collected via
//! the shared stream collector so partial/aborted streams never become writes.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::api::protocol::CreateMessageRequest;
use crate::api::unified::UnifiedClient;
use crate::engine::compact::{collect_summary_text, tail_chars};

use crate::engine::evolution::{Trajectory, TrajectoryOutcome};

/// Tail cap on the serialized trajectory text sent to the cheap model.
const TRAJECTORY_PROMPT_TAIL_CHARS: usize = 8_000;
/// Token cap for the single distillation response.
const DISTILL_MAX_TOKENS: u32 = 512;

/// Parsed `Title / Description / Content` distillation output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DistilledExperience {
    pub title: String,
    pub description: String,
    pub content: String,
}

/// Stub-able model seam for hermetic tests; production uses
/// [`UnifiedExperienceModel`].
#[async_trait]
pub trait ExperienceModel: Send + Sync {
    async fn complete(
        &self,
        prompt: String,
        model: String,
        timeout_secs: u64,
    ) -> Result<String, String>;
}

/// Production distillation model: one non-streaming-to-the-user, cheap-model
/// call bounded by the main API timeout, using the shared stream collector so
/// a partial/aborted response never becomes a memory write.
pub struct UnifiedExperienceModel {
    client: Arc<UnifiedClient>,
}

impl UnifiedExperienceModel {
    pub fn new(client: Arc<UnifiedClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl ExperienceModel for UnifiedExperienceModel {
    async fn complete(
        &self,
        prompt: String,
        model: String,
        timeout_secs: u64,
    ) -> Result<String, String> {
        let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        let request = CreateMessageRequest {
            model,
            messages: vec![json!({ "role": "user", "content": prompt })],
            system: Some(vec![json!({
                "type": "text",
                "text": "You distill recorded coding-agent trajectories into concise, reusable lessons.",
                "cache_control": {"type": "ephemeral"},
            })]),
            tools: None,
            max_tokens: DISTILL_MAX_TOKENS,
            stream: true,
            thinking: None,
            metadata: None,
            session_id: None,
        };
        let round_trip = async {
            let stream = self
                .client
                .create_message_stream(request)
                .await
                .map_err(|e| format!("{e}"))?;
            collect_summary_text(stream, abort_rx)
                .await
                .map_err(|e| format!("{}: {}", e.code, e.message))
        };
        match tokio::time::timeout(Duration::from_secs(timeout_secs), round_trip).await {
            Ok(Ok(text)) => Ok(text),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(format!("distillation timed out after {timeout_secs}s")),
        }
    }
}

/// Pick the cheap model for distillation: a haiku fallback when configured,
/// else the last configured fallback, else the primary model.
pub fn select_cheap_model(primary: &str, fallbacks: &[String]) -> String {
    fallbacks
        .iter()
        .find(|m| m.to_lowercase().contains("haiku"))
        .or_else(|| fallbacks.last())
        .cloned()
        .unwrap_or_else(|| primary.to_string())
}

/// Only terminal completed or failed trajectories carry a lesson worth
/// distilling; aborts and max-turn cutoffs are diagnostic, not reusable.
pub fn is_distillable(outcome: &TrajectoryOutcome) -> bool {
    matches!(
        outcome,
        TrajectoryOutcome::Completed { .. } | TrajectoryOutcome::Error { .. }
    )
}

/// Stable topic key for a distilled lesson: `exp:<first 16 hex of sha256>`.
/// Normalizing case/whitespace keeps `Title: "Fix Foo"` and `title: fix foo`
/// on the same topic so re-distillation no-ops or supersedes as intended.
pub fn experience_topic_key(title: &str) -> String {
    let normalized = title
        .trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let digest = Sha256::digest(normalized.as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("exp:{hex}")
}

/// Parse the `Title / Description / Content` response. Labels are
/// case-insensitive; continuation lines append to the current field.
pub fn parse_distillation(text: &str) -> Result<DistilledExperience, String> {
    let mut title = String::new();
    let mut description = String::new();
    let mut content_lines: Vec<String> = Vec::new();
    let mut current: Option<&str> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        let field = if lower.starts_with("title:") {
            Some("title")
        } else if lower.starts_with("description:") {
            Some("description")
        } else if lower.starts_with("content:") {
            Some("content")
        } else {
            None
        };
        if let Some(field) = field {
            let value = trimmed[field.len() + 1..].trim();
            current = Some(field);
            match field {
                "title" if title.is_empty() => title = value.to_string(),
                "description" if description.is_empty() => description = value.to_string(),
                "content" => content_lines.push(value.to_string()),
                _ => {}
            }
        } else if !trimmed.is_empty() {
            match current {
                Some("title") => append_word(&mut title, trimmed),
                Some("description") => append_word(&mut description, trimmed),
                Some("content") => content_lines.push(trimmed.to_string()),
                _ => {}
            }
        }
    }
    let content = content_lines
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        return Err("distillation response missing Title".to_string());
    }
    if content.is_empty() && description.is_empty() {
        return Err("distillation response missing Content".to_string());
    }
    Ok(DistilledExperience {
        title,
        description,
        content,
    })
}

fn append_word(target: &mut String, word: &str) {
    if !target.is_empty() {
        target.push(' ');
    }
    target.push_str(word);
}

fn outcome_label(outcome: &TrajectoryOutcome) -> String {
    match outcome {
        TrajectoryOutcome::Completed { final_text_preview } => {
            format!("completed (final answer preview: {final_text_preview})")
        }
        TrajectoryOutcome::Error { code, message } => format!("failed ({code}: {message})"),
        TrajectoryOutcome::MaxTurns => "max turns reached".to_string(),
        TrajectoryOutcome::Aborted => "aborted by user".to_string(),
    }
}

/// Tail-capped prompt describing one scrubbed terminal trajectory.
pub fn build_distillation_prompt(trajectory: &Trajectory) -> String {
    let mut details = format!("Task: {}\n", trajectory.user_prompt);
    for (i, action) in trajectory.assistant_actions.iter().enumerate() {
        details.push_str(&format!(
            "{}. {} (is_error={})\n   input: {}\n   output: {}\n",
            i + 1,
            action.tool_name,
            action.is_error,
            action.input_summary,
            action.output_summary
        ));
    }
    details.push_str(&format!(
        "Outcome: {}\n",
        outcome_label(&trajectory.outcome)
    ));
    let tail = tail_chars(&details, TRAJECTORY_PROMPT_TAIL_CHARS);
    format!(
        "Distill one reusable lesson from this coding-agent trajectory — what worked, \
         what failed, and the concrete reason. Focus on specifics (commands, paths, error codes), \
         not generic advice. Do not include credentials or secrets.\n\n\
         Trajectory:\n{tail}\n\n\
         Reply with exactly these three labels:\n\
         Title: <short stable title for this lesson>\n\
         Description: <one-sentence context>\n\
         Content: <one concise declarative lesson>"
    )
}

//! Trajectory → `Experience` memory distillation (#1364).
//!
//! Terminal trajectories already carry scrubbed, durable evidence of what
//! worked and what failed; this module distills one lesson per trajectory
//! into long-term memory so later sessions benefit without re-deriving it.
//!
//! The hook is fire-and-forget behind a single-flight gate
//! ([`ExperienceDistiller::maybe_spawn`]), mirroring
//! `engine/session_memory_bg.rs`: `record_trajectory` never awaits a model
//! call, a tail-capped prompt bounds input cost, and any model/parse/write
//! error is logged and dropped without touching the recorded trajectory.
//! Every write goes through `MemoryStore::add_with_topic` under topic
//! `exp:<sha256(normalized title)>` with `source=evolution:<trajectory id>`
//! and `importance=0.7`, so #1362 dedup/supersede and `validate_memory_content`
//! apply unchanged. Gated by `memory.experience_distillation` (default off).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::api::protocol::CreateMessageRequest;
use crate::api::unified::UnifiedClient;
use crate::engine::compact::tail_chars;
use crate::engine::memory::{MemoryCategory, MemoryStore, MemoryStoreRegistry};

use super::{Trajectory, TrajectoryOutcome};

/// Tail cap on the serialized trajectory text sent to the cheap model.
const TRAJECTORY_PROMPT_TAIL_CHARS: usize = 8_000;
/// Token cap for the single distillation response.
const DISTILL_MAX_TOKENS: u32 = 512;
/// Importance assigned to distilled Experience entries.
pub const EXPERIENCE_IMPORTANCE: f64 = 0.7;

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
            crate::engine::compact::collect_summary_text(stream, abort_rx)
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

/// Fire-and-forget, single-flight distillation hook installed on
/// [`super::EvolutionEngine`]. One task in flight at a time: trajectories
/// arriving while a distillation is running are dropped (their recorded
/// trajectory is intact), so a burst of runs cannot multiply model calls.
pub struct ExperienceDistiller {
    model: Arc<dyn ExperienceModel>,
    cheap_model: String,
    timeout_secs: u64,
    memory_stores: MemoryStoreRegistry,
    in_flight: Arc<AtomicBool>,
}

impl ExperienceDistiller {
    pub fn new(
        model: Arc<dyn ExperienceModel>,
        cheap_model: String,
        timeout_secs: u64,
        memory_stores: MemoryStoreRegistry,
    ) -> Self {
        Self {
            model,
            cheap_model,
            timeout_secs,
            memory_stores,
            in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Whether a distillation task is currently running.
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Check the config gate and single-flight slot, then spawn the model
    /// work without blocking the caller. Off = zero model calls, zero writes.
    pub fn maybe_spawn(self: &Arc<Self>, trajectory: &Trajectory) {
        if trajectory.tool_count == 0 || !is_distillable(&trajectory.outcome) {
            return;
        }
        // An empty cwd means "no project scope": use the default store
        // directly instead of letting `store_for("")` resolve a relative
        // `.kervan` beside the process's cwd.
        let store = if trajectory.cwd.is_empty() {
            self.memory_stores.default_store()
        } else {
            self.memory_stores.store_for(Path::new(&trajectory.cwd))
        };
        if !store.decay_config().experience_distillation {
            return;
        }
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let trajectory = trajectory.clone();
        let distiller = Arc::clone(self);
        tokio::spawn(async move {
            // Releases the single-flight slot on every exit path, including
            // panics (Drop runs while the task unwinds).
            let _guard = InFlightGuard(distiller.clone());
            distiller.distill_into(&trajectory, &store).await;
        });
    }

    /// One cheap-model call; on any error, log and drop so trajectory
    /// recording stays authoritative and the next trajectory still processes.
    async fn distill_into(&self, trajectory: &Trajectory, store: &MemoryStore) {
        let prompt = build_distillation_prompt(trajectory);
        let raw = match self
            .model
            .complete(prompt, self.cheap_model.clone(), self.timeout_secs)
            .await
        {
            Ok(raw) => raw,
            Err(e) => {
                warn!(
                    "[evolution] experience distillation model call failed for trajectory {}: {}",
                    trajectory.id, e
                );
                return;
            }
        };
        let distilled = match parse_distillation(&raw) {
            Ok(d) => d,
            Err(e) => {
                warn!(
                    "[evolution] experience distillation parse failed for trajectory {}: {}",
                    trajectory.id, e
                );
                return;
            }
        };
        let body = if distilled.content.is_empty() {
            distilled.description
        } else {
            distilled.content
        };
        let topic = experience_topic_key(&distilled.title);
        let source = format!("evolution:{}", trajectory.id);
        match store
            .add_with_topic(
                body,
                MemoryCategory::Experience,
                source,
                EXPERIENCE_IMPORTANCE,
                Some(topic),
            )
            .await
        {
            Ok(outcome) => {
                tracing::debug!(
                    "[evolution] distilled experience {} from trajectory {} (created={})",
                    outcome.entry.id,
                    trajectory.id,
                    outcome.created
                );
            }
            Err(e) => {
                warn!(
                    "[evolution] experience distillation write failed for trajectory {}: {}",
                    trajectory.id, e
                );
            }
        }
    }
}

/// Releases the distillation single-flight slot on task exit.
struct InFlightGuard(Arc<ExperienceDistiller>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.in_flight.store(false, Ordering::Release);
    }
}

#[cfg(test)]
#[path = "distill_tests.rs"]
mod tests;

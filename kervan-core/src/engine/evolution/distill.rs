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
//! apply unchanged. Gated by `memory.experience_distillation` (default on;
//! set `false` to opt out).

#[path = "distill_lesson.rs"]
mod distill_lesson;

pub use self::distill_lesson::{
    build_distillation_prompt, experience_topic_key, is_distillable, parse_distillation,
    select_cheap_model, DistilledExperience, ExperienceModel, UnifiedExperienceModel,
};

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tracing::warn;

use crate::engine::memory::{MemoryCategory, MemoryStore, MemoryStoreRegistry};

use super::Trajectory;

/// Importance assigned to distilled Experience entries.
pub const EXPERIENCE_IMPORTANCE: f64 = 0.7;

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

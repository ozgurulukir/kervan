//! Self-evolution engine — learns from interactions to create and improve skills.
//!
//! The learning loop:
//! 1. After complex tasks, extract reusable patterns as skills
//! 2. Track skill usage and outcomes for refinement
//! 3. Periodically self-evaluate and improve skills
//! 4. Export trajectory data for future model fine-tuning (RLHF)
//!
//! # Secret handling — a deliberate split
//!
//! Credentials are masked with [`crate::engine::security::redact_secrets`]
//! **before** anything is appended to `trajectories.jsonl`: the write path
//! (`record_trajectory`) masks every free-text field it is handed, and the
//! query loop masks tool input/output summaries *before* truncating them, so
//! a partially truncated token can never survive on disk. The store therefore
//! never holds a live token, even transiently.
//!
//! Absolute paths are **not** masked at write time — they are legitimately
//! useful when inspecting local trajectories — and are stripped only on export
//! ([`redact_training_text`]). Export still runs the secret pass as well, as
//! defence in depth for records written before write-time masking existed.
//!
//! The tradeoff: masking earlier loses context (a token that only becomes
//! recognisable from its surroundings may not match a pattern, and a masked
//! value can no longer be inspected for debugging). That is accepted — the
//! store is training data, not a debugging log.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

mod candidates;
pub mod distill;
mod rate;
use self::candidates::list_candidate_summaries_blocking;
pub use self::candidates::SkillCandidateSummary;
pub use self::distill::{ExperienceDistiller, ExperienceModel, UnifiedExperienceModel};
use self::rate::rate_last_trajectory_blocking;
pub use self::rate::{EvolutionError, RatedTrajectory};

// ── Session Summary (for session-close hook) ──

/// Structured summary of a completed session, extracted on session close.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    pub timestamp: String,
    pub cwd: String,
    pub model: String,
    pub duration_secs: u64,
    /// Number of user→assistant turns
    pub turn_count: usize,
    /// All user messages (truncated to 200 chars each)
    pub user_topics: Vec<String>,
    /// Tool usage frequency: (tool_name, count)
    pub tool_usage: Vec<(String, u32)>,
    /// Tools that returned errors: (tool_name, error_preview)
    pub errors: Vec<(String, String)>,
    /// Total token usage
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cache_read: u64,
    pub total_cost_usd: f64,
    /// Skills that were loaded/used during this session
    pub skills_used: Vec<String>,
}

// ── Configuration ──

const EVOLUTION_DIR: &str = "evolution";
const SKILL_CREATION_THRESHOLD: usize = 3; // min tool calls to consider a task "complex"
const SELF_EVAL_INTERVAL: usize = 15; // evaluate every N completed tasks
const TRAJECTORY_FILE: &str = "trajectories.jsonl";
const SKILL_STATS_FILE: &str = "skill_stats.json";
const SESSION_SUMMARIES_FILE: &str = "session_summaries.jsonl";
const PENDING_REVIEW_FILE: &str = "pending_review.json";

/// Byte budget for `trajectories.jsonl`. This is the *primary* bound: live
/// records average ~10 KB, so a record-count cap alone left the file at ~5 MB
/// and the byte gate permanently open, rewriting the whole store on every
/// recorded query. Compaction now trims from the tail until the serialized
/// file fits under this budget.
const TRAJECTORY_BYTE_BUDGET: u64 = 256 * 1024;
/// Secondary safety cap on the number of records kept. The byte budget is what
/// actually bounds the file; this keeps the record count (and therefore the
/// per-compaction parse cost) from growing without limit when records are tiny.
const TRAJECTORY_MAX_RECORDS: usize = 500;
/// Maximum number of auto-extracted skill candidates kept on disk. The store
/// had reached 526 files with no expiry; the newest N are kept, oldest swept.
const SKILL_CANDIDATE_CAP: usize = 200;

// ── Data structures ──

/// Attribution schema version stamped on newly recorded trajectories.
/// Records written before attribution existed carry no `schema_version`
/// field and deserialize as `0` (see every `#[serde(default)]` below), so the
/// legacy lines already on disk stay readable.
pub const TRAJECTORY_SCHEMA_VERSION: u32 = 1;

/// A recorded interaction trajectory for RLHF training data.
///
/// Every attribution field is `#[serde(default)]`: a line written by
/// pre-#382 code (which knew none of them) must still deserialize — the
/// operator's live store is full of those, and a single unparsable line
/// silently drops out of `export_training_data`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trajectory {
    pub id: String,
    pub timestamp: String,
    pub cwd: String,
    pub user_prompt: String,
    pub assistant_actions: Vec<TrajectoryAction>,
    pub outcome: TrajectoryOutcome,
    pub tool_count: usize,
    pub duration_ms: u64,
    /// User signal: was this interaction successful? None = not rated.
    pub user_rating: Option<TrajectoryRating>,
    /// Attribution schema version: 0 = legacy record, no attribution.
    #[serde(default)]
    pub schema_version: u32,
    /// Sub-agent label (`sub-agent:<role>`), None for ordinary sessions.
    #[serde(default)]
    pub agent_label: Option<String>,
    /// Parent session turn that spawned this run (sub-agents only).
    #[serde(default)]
    pub parent_turn_id: Option<u32>,
    /// Session the run belonged to.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Team run id (team sub-agents only).
    #[serde(default)]
    pub team_id: Option<String>,
    /// Background task id (background-task agents only).
    #[serde(default)]
    pub task_id: Option<String>,
}

/// Aggregate view over the trajectory store — what `evolution.stats` returns.
/// Counts are keyed by attribution value; unattributed records appear in
/// `total` but under no key (their sum is therefore <= `total`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrajectoryStats {
    pub total: usize,
    /// Records that could not be parsed (legacy-corrupt lines, etc.).
    pub unparsable_lines: usize,
    pub by_outcome: std::collections::BTreeMap<String, usize>,
    pub by_agent_label: std::collections::BTreeMap<String, usize>,
    pub by_team_id: std::collections::BTreeMap<String, usize>,
    pub by_session_id: std::collections::BTreeMap<String, usize>,
    /// Records carrying a user rating.
    pub rated: usize,
    /// `rated / total * 100`, 0.0 on an empty store.
    pub rated_pct: f64,
    pub bytes_on_disk: u64,
    pub oldest_timestamp: Option<String>,
    pub newest_timestamp: Option<String>,
}

/// Result of writing the training JSONL to a caller-supplied path.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrajectoryExport {
    pub path: String,
    pub rows: usize,
    /// Rows carrying a preference signal (`chosen`/`rejected`).
    pub rated_rows: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrajectoryAction {
    pub tool_name: String,
    pub input_summary: String,
    pub output_summary: String,
    pub is_error: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TrajectoryOutcome {
    /// Task completed normally (end_turn)
    Completed { final_text_preview: String },
    /// Task hit max turns
    MaxTurns,
    /// Task was aborted by user
    Aborted,
    /// Task errored
    Error { code: String, message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TrajectoryRating {
    Good,
    Bad,
    Neutral,
}

/// Statistics for a single skill's usage and effectiveness.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillStats {
    pub skill_name: String,
    pub times_loaded: u32,
    pub times_relevant: u32,
    pub times_succeeded: u32,
    pub times_failed: u32,
    pub last_used: Option<String>,
    pub version: u32,
    /// Whether this skill has been retired (auto-disabled due to poor performance).
    pub retired: bool,
    /// Reason for retirement, if retired.
    pub retired_reason: Option<String>,
}

/// Candidate skill extracted from a successful interaction.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillCandidate {
    pub name: String,
    pub description: String,
    pub trigger_pattern: String,
    pub procedure: String,
    pub source_trajectory_id: String,
    pub created_at: String,
}

impl SkillStats {
    fn new(name: &str) -> Self {
        Self {
            skill_name: name.to_string(),
            times_loaded: 0,
            times_relevant: 0,
            times_succeeded: 0,
            times_failed: 0,
            last_used: None,
            version: 1,
            retired: false,
            retired_reason: None,
        }
    }
}

// ── Phase 2 #8: Skill Self-Improvement Data Structures ──

/// Grade assigned to a skill during evaluation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SkillGrade {
    Excellent,
    Good,
    NeedsImprovement,
    Poor,
    Critical,
    InsufficientData,
}

/// Suggested action based on skill evaluation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SuggestedAction {
    None,
    MinorTweak,
    Improve,
    MajorRevision,
    Retire,
}

/// Result of evaluating a skill's effectiveness.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillEvaluation {
    pub skill_name: String,
    pub score: f64,
    pub grade: SkillGrade,
    pub diagnostics: Vec<String>,
    pub suggested_action: SuggestedAction,
}

/// A single improvement suggestion for a skill.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImprovementSuggestion {
    pub priority: u32,
    pub category: String,
    pub description: String,
}

/// Severity of a validation issue.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Severity {
    Error,
    Warning,
}

/// A single issue found during skill validation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub severity: Severity,
    pub message: String,
}

/// Result of validating a skill's integrity.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ValidationResult {
    pub skill_name: String,
    pub valid: bool,
    pub issues: Vec<ValidationIssue>,
}

/// Summary report from running a full improvement cycle.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImprovementCycleReport {
    pub skills_evaluated: usize,
    pub skills_improved: usize,
    pub skills_retired: usize,
    pub actions: Vec<String>,
}

/// What a training export actually contained.
///
/// Exists because a store with no `user_rating` at all exports a fully
/// `neutral` set that used to be indistinguishable from a healthy export: the
/// preference set was empty and nothing said so. `rated == 0` is the loud
/// signal, and `neutral` is the count of rows carrying no preference.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrainingExportSummary {
    /// Number of exported rows (one per stored trajectory).
    pub total: usize,
    /// Rows carrying a Good or Bad rating, i.e. usable preference signal.
    pub rated: usize,
    /// Rows labelled `chosen` (rated Good).
    pub chosen: usize,
    /// Rows labelled `rejected` (rated Bad).
    pub rejected: usize,
    /// Rows labelled `neutral` (rated Neutral, or never rated).
    pub neutral: usize,
    /// Distinct `pair_id`s — how many prompts actually have any rows.
    pub distinct_prompts: usize,
}

impl TrainingExportSummary {
    /// Fold one trajectory's rating into the counts.
    fn record(&mut self, rating: &Option<TrajectoryRating>) {
        self.total += 1;
        match rating {
            Some(TrajectoryRating::Good) => {
                self.rated += 1;
                self.chosen += 1;
            }
            Some(TrajectoryRating::Bad) => {
                self.rated += 1;
                self.rejected += 1;
            }
            _ => self.neutral += 1,
        }
    }
}

// ── Evolution Engine ──

pub struct EvolutionEngine {
    /// Fixed at construction (the daemon's evolution root) — never mutated,
    /// so no mutex: guarding an immutable `PathBuf` would only invite holding
    /// the guard across blocking I/O (invariant D).
    base_dir: PathBuf,
    task_count: Mutex<usize>,
    skills_dir: PathBuf,
    skill_stats: tokio::sync::Mutex<std::collections::HashMap<String, SkillStats>>,
    /// Serializes serialize+write as one unit in `save_stats`: the stats
    /// guard itself must not cross blocking I/O (§3.D), but without this
    /// exclusion two concurrent updaters could land writes out of order and
    /// let an older snapshot win on disk.
    stats_write_lock: tokio::sync::Mutex<()>,
    /// Serializes every trajectory-store writer (append+compact in
    /// `record_trajectory`, whole-file rewrite in `rate_last_trajectory`)
    /// so a concurrent rate+append cannot lose an update (#1073). A
    /// `std` mutex because the guard must cross into `spawn_blocking`
    /// closures; held only inside them, never across an await.
    trajectory_lock: std::sync::Arc<std::sync::Mutex<()>>,
    /// Installed once at daemon startup (#1364); `None` in standalone tests
    /// and headless callers that do not distill trajectories.
    experience_distiller: std::sync::OnceLock<std::sync::Arc<ExperienceDistiller>>,
}

impl EvolutionEngine {
    /// Install the fire-and-forget Experience distiller. Called once from
    /// daemon startup; the `memory.experience_distillation` flag is checked
    /// per trajectory from the store's live config, so config reload takes
    /// effect without reinstalling the hook.
    pub fn install_experience_distiller(&self, distiller: std::sync::Arc<ExperienceDistiller>) {
        let _ = self.experience_distiller.set(distiller);
    }

    /// Create a new evolution engine.
    /// Uses the daemon home root (`KERVAN_HOME` override, then `~/.kervan`)
    /// for personal cross-project learning.
    pub fn new(_cwd: &Path) -> Self {
        // No state root: nothing is seeded and the empty paths below make every
        // write fail, instead of learning into a cwd-relative `./.kervan` (#669).
        let home = crate::brand::home_opt();
        let base_dir = home
            .as_ref()
            .map(|h| h.join(EVOLUTION_DIR))
            .unwrap_or_default();
        let skills_dir = home.as_ref().map(|h| h.join("skills")).unwrap_or_default();
        if !skills_dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(&skills_dir);
        }
        Self {
            base_dir,
            task_count: Mutex::new(0),
            skills_dir: skills_dir.clone(),
            skill_stats: tokio::sync::Mutex::new(load_skill_stats(&skills_dir)),
            stats_write_lock: tokio::sync::Mutex::new(()),
            trajectory_lock: std::sync::Arc::new(std::sync::Mutex::new(())),
            experience_distiller: std::sync::OnceLock::new(),
        }
    }

    /// Switch project — evolution data stays global, only resets task counter.
    pub async fn switch_project(&self, _cwd: &Path) {
        let mut count = self.task_count.lock().await;
        *count = 0;
    }

    /// Constructor writing under an explicit base directory. Hermetic tests
    /// use this so they never touch the real `~/.kervan` (#605). `base_dir`
    /// plays `new()`'s `<home>/evolution` root, with `skills/` nested inside it.
    pub fn with_base_dir(base_dir: std::path::PathBuf) -> Self {
        let skills_dir = base_dir.join("skills");
        Self {
            base_dir: base_dir.clone(),
            task_count: Mutex::new(0),
            skills_dir: skills_dir.clone(),
            skill_stats: tokio::sync::Mutex::new(load_skill_stats(&skills_dir)),
            stats_write_lock: tokio::sync::Mutex::new(()),
            trajectory_lock: std::sync::Arc::new(std::sync::Mutex::new(())),
            experience_distiller: std::sync::OnceLock::new(),
        }
    }

    /// Record a completed interaction as a trajectory.
    /// Called after each query loop completes.
    ///
    /// * Runs with `tool_count == 0` are **not** recorded: nothing was done, so
    ///   they carry no training signal and only inflate the store. Every other
    ///   outcome — including `Aborted` — is recorded: an abort is diagnostic.
    /// * Every free-text field is secret-masked before it is serialized, so the
    ///   store never holds a live credential (see the module header).
    pub async fn record_trajectory(&self, mut trajectory: Trajectory) {
        let dir = self.base_dir.clone();
        let traj_path = dir.join(TRAJECTORY_FILE);

        // Zero-tool runs are noise, not training data. The task counter below
        // still advances: skipping storage must not perturb self-eval cadence.
        if trajectory.tool_count > 0 {
            scrub_trajectory_secrets(&mut trajectory);
            if let Ok(line) = serde_json::to_string(&trajectory) {
                let dir_clone = dir.clone();
                let trajectory_lock = self.trajectory_lock.clone();
                tokio::task::spawn_blocking(move || {
                    // Append+compact must be atomic against a concurrent
                    // rate rewrite, or the rate's whole-file write can
                    // clobber this append (and vice versa) (#1073).
                    let _guard = trajectory_lock.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = std::fs::create_dir_all(&dir_clone) {
                        crate::log_lifecycle!(
                            warn,
                            "[evolution] WARNING: could not create trajectories dir {}: {}",
                            dir_clone.display(),
                            e
                        );
                        return;
                    }
                    use std::io::Write;
                    let appended = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&traj_path)
                        .and_then(|mut f| writeln!(f, "{}", line));
                    if let Err(e) = appended {
                        crate::log_lifecycle!(
                            warn,
                            "[evolution] WARNING: could not append trajectory to {}: {}",
                            traj_path.display(),
                            e
                        );
                    }
                    compact_trajectories_if_needed(
                        &traj_path,
                        TRAJECTORY_MAX_RECORDS,
                        TRAJECTORY_BYTE_BUDGET,
                    );
                })
                .await
                .unwrap_or_else(|e| {
                    crate::log_lifecycle!(
                        warn,
                        "[evolution] WARNING: trajectory append task failed: {}",
                        e
                    );
                });
            }
        }

        // Fire-and-forget distillation of terminal trajectories (#1364).
        // The append above is already complete; model work runs in a
        // single-flight background task and never holds up recording.
        if let Some(distiller) = self.experience_distiller.get().cloned() {
            distiller.maybe_spawn(&trajectory);
        }

        // Increment task count
        let count = {
            let mut count = self.task_count.lock().await;
            *count += 1;
            *count
        };

        // Check if we should trigger skill creation
        if trajectory.tool_count >= SKILL_CREATION_THRESHOLD {
            if let TrajectoryOutcome::Completed { .. } = &trajectory.outcome {
                let candidate = self.extract_skill_candidate(&trajectory);
                self.save_skill_candidate(&dir, &candidate).await;
                crate::log_lifecycle!(
                    info,
                    "Evolution: skill candidate '{}' extracted from trajectory {}",
                    candidate.name,
                    trajectory.id
                );
            }
        }

        // Check if we should trigger self-evaluation
        if count % SELF_EVAL_INTERVAL == 0 && count > 0 {
            crate::log_lifecycle!(
                info,
                "Evolution: self-evaluation triggered at task count {}",
                count
            );
            // Self-evaluation is done asynchronously by the LLM in the next interaction
            // We write a nudge file that gets picked up by the system prompt builder
            let nudge_path = dir.join("pending_eval.json");
            let nudge = serde_json::json!({
                "type": "self_evaluation",
                "task_count": count,
                "timestamp": chrono::Utc::now().to_rfc3339(),
            });
            let nudge_json = serde_json::to_string_pretty(&nudge).unwrap_or_default();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = std::fs::write(&nudge_path, nudge_json) {
                    crate::log_lifecycle!(
                        warn,
                        "[evolution] WARNING: could not write nudge file {}: {}",
                        nudge_path.display(),
                        e
                    );
                }
            })
            .await
            .unwrap_or_else(|e| {
                crate::log_lifecycle!(warn, "[evolution] WARNING: nudge write task failed: {}", e);
            });
        }
    }

    /// Extract a skill candidate from a successful trajectory.
    fn extract_skill_candidate(&self, trajectory: &Trajectory) -> SkillCandidate {
        // Build a procedure description from the tool actions
        let steps: Vec<String> = trajectory
            .assistant_actions
            .iter()
            .filter(|a| !a.is_error)
            .enumerate()
            .map(|(i, a)| {
                format!(
                    "{}. Use `{}`: {}",
                    i + 1,
                    a.tool_name,
                    redact_training_text(&a.input_summary)
                )
            })
            .collect();

        let procedure = steps.join("\n");

        // Derive a name from the user prompt (first 50 chars, slugified)
        let name_raw = trajectory.user_prompt.chars().take(50).collect::<String>();
        let name = slugify(&name_raw);

        SkillCandidate {
            name,
            description: format!(
                "Auto-generated from: {}",
                redact_training_text(&trajectory.user_prompt)
                    .chars()
                    .take(100)
                    .collect::<String>()
            ),
            trigger_pattern: redact_training_text(&trajectory.user_prompt)
                .chars()
                .take(200)
                .collect(),
            procedure,
            source_trajectory_id: trajectory.id.clone(),
            created_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// Save a skill candidate to the candidates directory for review/promotion.
    ///
    /// The directory is bounded: after every save the oldest candidates beyond
    /// [`SKILL_CANDIDATE_CAP`] are swept, so it cannot grow without limit the
    /// way it did before (526 files, never promoted, never cleaned).
    async fn save_skill_candidate(&self, dir: &Path, candidate: &SkillCandidate) {
        let candidates_dir = dir.join("candidates");
        let filename = format!("{}.json", candidate.name);
        let json = serde_json::to_string_pretty(candidate);
        tokio::task::spawn_blocking(move || {
            if let Err(e) = std::fs::create_dir_all(&candidates_dir) {
                crate::log_lifecycle!(
                    warn,
                    "[evolution] WARNING: could not create candidates dir {}: {}",
                    candidates_dir.display(),
                    e
                );
            }

            if let Ok(json) = json {
                let path = candidates_dir.join(&filename);
                if let Err(e) = std::fs::write(&path, json) {
                    crate::log_lifecycle!(
                        warn,
                        "[evolution] WARNING: could not write candidate {}: {}",
                        path.display(),
                        e
                    );
                }
            }

            sweep_skill_candidates(&candidates_dir, SKILL_CANDIDATE_CAP);
        })
        .await
        .unwrap_or_else(|e| {
            crate::log_lifecycle!(
                warn,
                "[evolution] WARNING: skill candidate save task failed: {}",
                e
            );
        });
    }

    /// Promote a skill candidate to an actual skill file.
    /// Skills go to `<daemon home>/skills/` (personal, cross-project) by
    /// default; the daemon home honors the `KERVAN_HOME` override.
    pub async fn promote_skill(
        &self,
        _cwd: &Path,
        candidate_name: &str,
        skill_content: &str,
    ) -> Result<String, String> {
        if !is_safe_skill_name(candidate_name) {
            return Err("Cannot promote skill because the candidate name is invalid. Use letters, numbers, '-' or '_'.".into());
        }
        let skills_dir = crate::brand::state_dir("skills")
            .ok_or("Cannot promote skill: no state root (KERVAN_HOME / HOME) is set")?;

        let skill_path = skills_dir.join(format!("{}.md", candidate_name));
        let candidate_path = self
            .base_dir
            .join("candidates")
            .join(format!("{}.json", candidate_name));
        let task_skill_path = skill_path.clone();
        let skill_content = skill_content.to_string();
        tokio::task::spawn_blocking(move || {
            let _ = std::fs::create_dir_all(&skills_dir);
            let result = std::fs::write(&task_skill_path, skill_content)
                .map_err(|e| format!("Failed to write skill: {}", e));
            // The candidate is only consumed once the skill file exists.
            if result.is_ok() {
                let _ = std::fs::remove_file(&candidate_path);
            }
            result
        })
        .await
        .unwrap_or_else(|e| Err(format!("skill promotion task failed: {}", e)))?;

        crate::log_lifecycle!(
            info,
            "Evolution: promoted skill '{}' to {}",
            candidate_name,
            skill_path.display()
        );
        Ok(skill_path.to_string_lossy().to_string())
    }

    /// Record a user rating for the most recent trajectory, optionally
    /// scoped to one session (#1052).
    ///
    /// With `session_id = Some`, only trajectories recorded by that
    /// session match — the most recent one wins — so a `/rate` typed in
    /// one surface can never stamp another surface's turn. With `None`,
    /// the most recent trajectory overall is rated (legacy callers
    /// without a session). Every failure is a typed [`EvolutionError`]
    /// the caller relays to the operator; nothing is swallowed.
    pub async fn rate_last_trajectory(
        &self,
        session_id: Option<&str>,
        rating: TrajectoryRating,
    ) -> Result<RatedTrajectory, EvolutionError> {
        let traj_path = self.base_dir.join(TRAJECTORY_FILE);
        let session_id = session_id.map(str::to_string);
        let trajectory_lock = self.trajectory_lock.clone();

        // Read all trajectories, update the match, rewrite — the rewrite
        // touches the whole store, so run it off the async runtime (#953).
        // The blocking body takes the trajectory lock so the rewrite is
        // atomic against a concurrent append+compact (#1073).
        tokio::task::spawn_blocking(move || {
            rate_last_trajectory_blocking(
                &traj_path,
                session_id.as_deref(),
                rating,
                &trajectory_lock,
            )
        })
        .await
        .map_err(|e| EvolutionError::TaskFailed(format!("trajectory rating task failed: {e}")))?
    }

    /// List pending skill candidates, newest first.
    ///
    /// Ordered by `created_at` descending (filename as a deterministic
    /// tie-break) instead of `read_dir` order, so the useful candidates are at
    /// the top of the list the agent sees.
    pub async fn list_candidates(&self) -> Vec<SkillCandidate> {
        let candidates_dir = self.base_dir.join("candidates");
        // Directory scan plus one read per candidate: must not run on a
        // runtime worker (the prompt builder calls this once per query).
        match tokio::task::spawn_blocking(move || load_candidates_newest_first(&candidates_dir))
            .await
        {
            Ok(candidates) => candidates
                .into_iter()
                .map(|(candidate, _)| candidate)
                .collect(),
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[evolution] WARNING: candidate listing task failed: {}",
                    e
                );
                Vec::new()
            }
        }
    }

    /// Operator-facing candidate summaries (#1053): newest `limit`
    /// pending candidates joined with their source-trajectory rating,
    /// plus the total pending count. Read-only; off the async runtime.
    pub async fn list_candidate_summaries(
        &self,
        limit: usize,
    ) -> (Vec<SkillCandidateSummary>, usize) {
        let base_dir = self.base_dir.clone();
        match tokio::task::spawn_blocking(move || {
            list_candidate_summaries_blocking(&base_dir, limit)
        })
        .await
        {
            Ok(result) => result,
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[evolution] WARNING: candidate summary task failed: {}",
                    e
                );
                (Vec::new(), 0)
            }
        }
    }

    /// Check if there's a pending self-evaluation nudge.
    ///
    /// Consumption is atomic: `rename` succeeds for exactly one concurrent
    /// reader, so parallel engine submissions can never double-consume (or
    /// both lose) the same nudge.
    pub async fn check_pending_eval(&self) -> Option<Value> {
        let dir = self.base_dir.clone();
        tokio::task::spawn_blocking(move || {
            let nudge_path = dir.join("pending_eval.json");
            let consumed_path = dir.join("pending_eval.json.consumed");
            if std::fs::rename(&nudge_path, &consumed_path).is_ok() {
                let content = std::fs::read_to_string(&consumed_path).ok()?;
                let _ = std::fs::remove_file(&consumed_path);
                serde_json::from_str(&content).ok()
            } else {
                None
            }
        })
        .await
        .unwrap_or_else(|e| {
            crate::log_lifecycle!(warn, "[evolution] WARNING: nudge check task failed: {}", e);
            None
        })
    }

    /// Build a system prompt fragment for the evolution system.
    /// Includes pending evaluations, session reviews, and skill candidates.
    pub async fn build_prompt_fragment(&self, _cwd: &Path) -> Option<String> {
        let mut parts = Vec::new();

        // Check for pending session review (from previous session's close hook)
        let dir = self.base_dir.clone();
        // Atomic consumption: rename wins for exactly one concurrent reader.
        let review = tokio::task::spawn_blocking(move || {
            let review_path = dir.join(PENDING_REVIEW_FILE);
            let consumed_path = dir.join("pending_review.json.consumed");
            if std::fs::rename(&review_path, &consumed_path).is_ok() {
                std::fs::read_to_string(&consumed_path)
                    .ok()
                    .and_then(|content| serde_json::from_str::<Value>(&content).ok())
                    .inspect(|_| {
                        let _ = std::fs::remove_file(&consumed_path);
                    })
            } else {
                None
            }
        })
        .await
        .unwrap_or_else(|e| {
            crate::log_lifecycle!(warn, "[evolution] WARNING: review check task failed: {}", e);
            None
        });
        if let Some(review) = review {
            {
                let session_id = review
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let turn_count = review
                    .get("turn_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let topics = review
                    .get("user_topics")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str())
                            .take(10)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let tools = review
                    .get("tools_used")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str())
                            .take(10)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let errors_count = review
                    .get("errors_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let skills = review
                    .get("skills_used")
                    .and_then(|v| v.as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>())
                    .unwrap_or_default();

                let topics_str = if topics.is_empty() {
                    "  (none)".to_string()
                } else {
                    topics
                        .iter()
                        .enumerate()
                        .map(|(i, t)| {
                            format!(
                                "  {}. {}{}",
                                i + 1,
                                t.chars().take(100).collect::<String>(),
                                if t.len() > 100 { "..." } else { "" }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };

                let tools_str = if tools.is_empty() {
                    "  (none)".to_string()
                } else {
                    tools
                        .iter()
                        .map(|t| format!("  - {}", t))
                        .collect::<Vec<_>>()
                        .join("\n")
                };

                parts.push(format!(
                        "# 🔁 Last Session Review (Auto-Generated)\n\
                        The previous session `{}` had {} turns. Here's what happened:\n\
                        \n\
                        ## User Topics:\n{}\n\
                        \n\
                        ## Tools Used:\n{}\n\
                        \n\
                        ## Errors: {}\n\
                        \n\
                        ## Skills Loaded: {}\n\
                        \n\
                        **Self-improvement nudge**: Reflect on the above. Ask yourself:\n\
                        - Were there repetitive patterns that should become a skill?\n\
                        - Did any errors reveal a gap in your knowledge or approach?\n\
                        - Should any preferences or decisions be saved to long-term memory?\n\
                        - Was there a workflow that could be streamlined?\n\
                        \n\
                        If yes, use the `Evolve` tool to create/improve skills, or `MemoryTool` to save insights.\n",
                        session_id,
                        turn_count,
                        topics_str,
                        tools_str,
                        errors_count,
                        if skills.is_empty() { "none".to_string() } else { skills.join(", ") },
                    ));
            }
        }
        // Check for pending self-evaluation
        if let Some(eval) = self.check_pending_eval().await {
            let task_count = eval.get("task_count").and_then(|v| v.as_u64()).unwrap_or(0);
            parts.push(format!(
                "# Self-Evaluation Nudge\n\n\
                 You have completed {} tasks since the last evaluation. \
                 Take a moment to reflect:\n\
                 - What patterns have you noticed in the user's requests?\n\
                 - Are there repetitive workflows that could become skills?\n\
                 - Which of your approaches worked well vs poorly?\n\
                 Use the `evolve` tool to create or improve skills based on your observations.\n",
                task_count
            ));
        }

        // List pending skill candidates (capped — this text joins the
        // system prompt, so a long-lived candidates dir must not flood it)
        let candidates = self.list_candidates().await;
        if !candidates.is_empty() {
            parts.push("# Pending Skill Candidates\n\nThe following skill candidates were auto-extracted from successful interactions. Consider promoting the useful ones:\n".to_string());
            for c in candidates.iter().take(10) {
                parts.push(format!(
                    "- **{}**: {}\n  Trigger: {}\n",
                    c.name,
                    c.description,
                    c.trigger_pattern.chars().take(80).collect::<String>()
                ));
            }
        }

        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n"))
        }
    }

    /// ── Session-close hook ──
    ///
    /// Called when the last client disconnects from a shared session.
    /// Extracts a structured summary from the session transcript and writes it
    /// to `session_summaries.jsonl`.  Also generates a `pending_review.json` that
    /// the *next* session's system prompt will pick up, guiding the LLM to
    /// reflect on what it learned.
    ///
    /// This is pure Rust — no LLM call, fast and reliable.
    #[allow(clippy::too_many_arguments)]
    pub async fn on_session_close(
        &self,
        session_id: &str,
        cwd: &str,
        model: &str,
        messages: &[crate::models::message::Message],
        total_usage: &crate::models::message::Usage,
        total_cost_usd: f64,
        session_duration_secs: u64,
    ) {
        use crate::models::message::{ContentBlock, MessageContent};

        let mut user_topics: Vec<String> = Vec::new();
        let mut tool_counts: std::collections::HashMap<String, u32> =
            std::collections::HashMap::new();
        let mut errors: Vec<(String, String)> = Vec::new();
        let mut skills_used: Vec<String> = Vec::new();
        let mut turn_count: usize = 0;

        for msg in messages {
            match &msg.content {
                MessageContent::User {
                    message,
                    tool_use_result,
                    ..
                } => {
                    // Extract user text topics
                    if tool_use_result.is_none() {
                        let text = extract_text_from_value(&message.content);
                        if !text.is_empty() {
                            let truncated: String = text.chars().take(200).collect();
                            user_topics.push(truncated);
                            turn_count += 1;
                        }
                    }
                    // Extract tool-result errors
                    if let Some(tr) = tool_use_result {
                        if tr.is_error {
                            let output_str = match &tr.output {
                                Value::String(s) => s.clone(),
                                other => serde_json::to_string(other).unwrap_or_default(),
                            };
                            let preview: String = output_str.chars().take(150).collect();
                            errors.push(("tool_result".to_string(), preview));
                        }
                    }
                }
                MessageContent::Assistant { message, .. } => {
                    for block in &message.content {
                        match block {
                            ContentBlock::ToolUse { name, input, .. } => {
                                *tool_counts.entry(name.clone()).or_insert(0) += 1;

                                // Detect skill loading (Skill tool calls)
                                if name == "Skill" {
                                    if let Some(s) = input.get("skill").and_then(|v| v.as_str()) {
                                        if s != "__list__" && !skills_used.contains(&s.to_string())
                                        {
                                            skills_used.push(s.to_string());
                                        }
                                    }
                                }
                            }
                            ContentBlock::Text { .. } => {}
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }

        // Sort tool usage by count descending
        let mut tool_usage: Vec<(String, u32)> = tool_counts.into_iter().collect();
        tool_usage.sort_by_key(|a| std::cmp::Reverse(a.1));

        // Limit errors to 10
        errors.truncate(10);

        let summary = SessionSummary {
            session_id: session_id.to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            cwd: cwd.to_string(),
            model: model.to_string(),
            duration_secs: session_duration_secs,
            turn_count,
            user_topics,
            tool_usage,
            errors,
            total_input_tokens: total_usage.input_tokens,
            total_output_tokens: total_usage.output_tokens,
            total_cache_read: total_usage.cache_read_input_tokens.unwrap_or(0),
            total_cost_usd,
            skills_used,
        };

        // ── Persist to session_summaries.jsonl ──
        let dir = self.base_dir.clone();
        let summary_line = serde_json::to_string(&summary);

        // ── Generate pending_review.json for next session ──
        // Only if the session had enough content to be worth reviewing
        let review_json = if summary.turn_count >= 2 {
            let review = serde_json::json!({
                "type": "session_review",
                "session_id": summary.session_id,
                "timestamp": summary.timestamp,
                "cwd": summary.cwd,
                "turn_count": summary.turn_count,
                "duration_secs": summary.duration_secs,
                "total_cost_usd": summary.total_cost_usd,
                "tools_used": summary.tool_usage.iter()
                    .map(|(name, count)| format!("{} ({}×)", name, count))
                    .collect::<Vec<_>>(),
                "user_topics": summary.user_topics,
                "errors_count": summary.errors.len(),
                "skills_used": summary.skills_used,
            });
            serde_json::to_string_pretty(&review).ok()
        } else {
            None
        };
        tokio::task::spawn_blocking(move || {
            if let Err(e) = std::fs::create_dir_all(&dir) {
                crate::log_lifecycle!(
                    warn,
                    "[evolution] WARNING: could not create evolution dir {}: {}",
                    dir.display(),
                    e
                );
                return;
            }
            use std::io::Write;
            if let Ok(line) = summary_line {
                let summaries_path = dir.join(SESSION_SUMMARIES_FILE);
                let appended = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&summaries_path)
                    .and_then(|mut f| writeln!(f, "{}", line));
                if let Err(e) = appended {
                    crate::log_lifecycle!(
                        warn,
                        "[evolution] WARNING: could not append session summary: {}",
                        e
                    );
                }
            }
            if let Some(json) = review_json {
                let review_path = dir.join(PENDING_REVIEW_FILE);
                if let Err(e) = std::fs::write(&review_path, json) {
                    crate::log_lifecycle!(
                        warn,
                        "[evolution] WARNING: could not write pending review: {}",
                        e
                    );
                }
            }
        })
        .await
        .unwrap_or_else(|e| {
            crate::log_lifecycle!(
                warn,
                "[evolution] WARNING: session close persistence task failed: {}",
                e
            );
        });

        crate::log_lifecycle!(
            info,
            session_id = %session_id,
            "Evolution: session-close hook for '{}' — {} turns, {} tools, {} errors, ${:.4} cost",
            session_id,
            summary.turn_count,
            summary.tool_usage.len(),
            summary.errors.len(),
            summary.total_cost_usd
        );
    }

    /// Export trajectories as **flat, labelled rows**, one per trajectory.
    ///
    /// This is deliberately *not* a pre-paired `(prompt, chosen, rejected)`
    /// dataset — the previous docstring claimed it was, and downstream
    /// consumers reading that claim produced garbage. What is actually emitted
    /// is one JSON object per stored trajectory:
    ///
    /// ```json
    /// {"prompt": "...", "response": "...", "rating": "chosen|rejected|neutral",
    ///  "tool_count": 3, "duration_ms": 1234, "pair_id": "9f2c0a1b3d4e5f60"}
    /// ```
    ///
    /// * `rating` is `chosen` for a `Good` user rating, `rejected` for `Bad`,
    ///   and `neutral` for `Neutral` or unrated.
    /// * `pair_id` is a stable hash of the whitespace-normalised, lowercased
    ///   prompt, so rows that answer the same question share an id and a DPO
    ///   consumer *can* group them. Grouping — and how to break ties inside a
    ///   group — is left to the caller; no grouping semantics are invented here.
    ///
    /// Use [`Self::export_training_data_with_summary`] when you also need the
    /// counts (an all-unrated store is a real outcome worth reporting).
    pub async fn export_training_data(&self) -> Vec<Value> {
        self.export_training_data_with_summary().await.0
    }

    /// Same as [`Self::export_training_data`], plus a [`TrainingExportSummary`]
    /// describing what was exported — in particular `rated`, which is `0` when
    /// the store holds no preference signal at all (an empty DPO set used to
    /// look exactly like a successful export).
    pub async fn export_training_data_with_summary(&self) -> (Vec<Value>, TrainingExportSummary) {
        let traj_path = self.base_dir.join(TRAJECTORY_FILE);
        let mut training_rows = Vec::new();
        let mut summary = TrainingExportSummary::default();
        let mut pair_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

        let content =
            match tokio::task::spawn_blocking(move || std::fs::read_to_string(&traj_path)).await {
                Ok(Ok(c)) => c,
                // A missing store is not an error: there is simply nothing to export.
                Ok(Err(_)) => return (training_rows, summary),
                Err(e) => {
                    crate::log_lifecycle!(
                        warn,
                        "[evolution] WARNING: training export task failed: {}",
                        e
                    );
                    return (training_rows, summary);
                }
            };

        let trajectories: Vec<Trajectory> = content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();

        for traj in &trajectories {
            let actions_text: String = traj
                .assistant_actions
                .iter()
                .map(|a| {
                    format!(
                        "[{}] {}",
                        a.tool_name,
                        redact_training_text(&a.input_summary)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");

            let outcome_text = match &traj.outcome {
                TrajectoryOutcome::Completed { final_text_preview } => {
                    redact_training_text(final_text_preview)
                }
                TrajectoryOutcome::MaxTurns => "[max turns reached]".to_string(),
                TrajectoryOutcome::Aborted => "[aborted by user]".to_string(),
                TrajectoryOutcome::Error { message, .. } => {
                    format!("[error: {}]", redact_training_text(message))
                }
            };

            let response = format!("{}\n\n{}", actions_text, outcome_text);

            let rating_label = match &traj.user_rating {
                Some(TrajectoryRating::Good) => "chosen",
                Some(TrajectoryRating::Bad) => "rejected",
                _ => "neutral",
            };

            summary.record(&traj.user_rating);
            let pair_id = prompt_pair_id(&normalise_prompt(&traj.user_prompt));
            pair_ids.insert(pair_id.clone());

            training_rows.push(serde_json::json!({
                "prompt": redact_training_text(&traj.user_prompt),
                "response": response,
                "rating": rating_label,
                "pair_id": pair_id,
                "tool_count": traj.tool_count,
                "duration_ms": traj.duration_ms,
            }));
        }

        summary.distinct_prompts = pair_ids.len();
        (training_rows, summary)
    }

    /// Write the training JSONL to `path` and report what was written.
    ///
    /// Rows come from [`Self::export_training_data`] verbatim — redaction and
    /// row building happen there and nowhere else (a second copy of the
    /// masking logic would silently drift).
    pub async fn export_training_data_to(&self, path: &Path) -> Result<TrajectoryExport, String> {
        let rows = self.export_training_data().await;
        let rated_rows = rows
            .iter()
            .filter(|row| row.get("rating").and_then(|r| r.as_str()) != Some("neutral"))
            .count();

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(e) = tokio::fs::create_dir_all(parent).await {
                    return Err(format!(
                        "could not create export directory {}: {}",
                        parent.display(),
                        e
                    ));
                }
            }
        }

        let mut body = String::new();
        for row in &rows {
            body.push_str(&serde_json::to_string(row).map_err(|e| e.to_string())?);
            body.push('\n');
        }
        crate::fs_atomic::write_atomic_async(path.to_path_buf(), body.into_bytes())
            .await
            .map_err(|e| format!("could not write export file {}: {}", path.display(), e))?;

        Ok(TrajectoryExport {
            path: path.to_string_lossy().to_string(),
            rows: rows.len(),
            rated_rows,
        })
    }

    /// Aggregate the trajectory store by outcome and by attribution.
    ///
    /// Advisory read: a missing store is an all-zero report, never an error,
    /// and unparsable lines are counted instead of failing the whole read.
    pub async fn trajectory_stats(&self) -> TrajectoryStats {
        let traj_path = self.base_dir.join(TRAJECTORY_FILE);
        // Advisory read, off the async runtime: this runs on the IPC health
        // path, so a slow disk must not stall a runtime worker (#953).
        let (bytes_on_disk, content) = tokio::task::spawn_blocking(move || {
            let bytes_on_disk = std::fs::metadata(&traj_path).map(|m| m.len()).unwrap_or(0);
            (bytes_on_disk, std::fs::read_to_string(&traj_path).ok())
        })
        .await
        .unwrap_or_else(|e| {
            crate::log_lifecycle!(
                warn,
                "[evolution] WARNING: trajectory stats task failed: {}",
                e
            );
            (0, None)
        });

        let mut stats = TrajectoryStats {
            bytes_on_disk,
            ..TrajectoryStats::default()
        };

        let content = match content {
            Some(c) => c,
            None => return stats,
        };

        for line in content.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(traj) = serde_json::from_str::<Trajectory>(line) else {
                stats.unparsable_lines += 1;
                continue;
            };
            stats.total += 1;
            *stats
                .by_outcome
                .entry(trajectory_outcome_key(&traj.outcome).to_string())
                .or_insert(0) += 1;
            if let Some(label) = traj.agent_label.as_deref() {
                *stats.by_agent_label.entry(label.to_string()).or_insert(0) += 1;
            }
            if let Some(team) = traj.team_id.as_deref() {
                *stats.by_team_id.entry(team.to_string()).or_insert(0) += 1;
            }
            if let Some(session) = traj.session_id.as_deref() {
                *stats.by_session_id.entry(session.to_string()).or_insert(0) += 1;
            }
            if traj.user_rating.is_some() {
                stats.rated += 1;
            }
            // RFC3339 timestamps in UTC sort lexicographically in
            // chronological order, so no date parsing is needed here.
            stats.oldest_timestamp = Some(match stats.oldest_timestamp.take() {
                Some(current) if current <= traj.timestamp => current,
                _ => traj.timestamp.clone(),
            });
            stats.newest_timestamp = Some(match stats.newest_timestamp.take() {
                Some(current) if current >= traj.timestamp => current,
                _ => traj.timestamp.clone(),
            });
        }

        if stats.total > 0 {
            stats.rated_pct = (stats.rated as f64 / stats.total as f64) * 100.0;
        }
        stats
    }

    // -----------------------------------------------------------------------
    // Phase 2 #8: Skill Self-Improvement Loop (5-stage cycle)
    //   1. Collect  — record_trajectory (already exists)
    //   2. Evaluate — evaluate_skill effectiveness
    //   3. Improve  — generate improvement suggestions
    //   4. Validate — check skill integrity
    //   5. Retire   — auto-disable persistently poor skills
    // -----------------------------------------------------------------------

    /// Stage 2: Evaluate a skill's effectiveness based on accumulated stats.
    ///
    /// Returns a [`SkillEvaluation`] with score (0.0–1.0) and diagnostics.
    pub async fn evaluate_skill(&self, skill_name: &str) -> SkillEvaluation {
        let stats = self.get_or_create_stats(skill_name).await;

        // Skip evaluation if too few data points
        if stats.times_loaded < 3 {
            return SkillEvaluation {
                skill_name: skill_name.to_string(),
                score: 1.0, // neutral — not enough data
                grade: SkillGrade::InsufficientData,
                diagnostics: vec!["Not enough usage data for evaluation (need ≥3 loads)".into()],
                suggested_action: SuggestedAction::None,
            };
        }

        let total_invocations = stats.times_relevant;
        let total_outcomes = stats.times_succeeded + stats.times_failed;
        let mut diagnostics: Vec<String> = Vec::new();
        let mut score = 1.0_f64;

        // Factor 1: Relevance rate (loaded vs actually relevant)
        if total_invocations > 0 {
            let relevance_rate = stats.times_relevant as f64 / stats.times_loaded as f64;
            if relevance_rate < 0.3 {
                score *= 0.6;
                diagnostics.push(format!(
                    "Low relevance rate: {:.0}% (loaded {} times, relevant {} times)",
                    relevance_rate * 100.0,
                    stats.times_loaded,
                    stats.times_relevant,
                ));
            } else if relevance_rate < 0.5 {
                score *= 0.8;
                diagnostics.push(format!(
                    "Moderate relevance rate: {:.0}%",
                    relevance_rate * 100.0,
                ));
            }
        }

        // Factor 2: Success rate (when invoked, did it help?)
        if total_outcomes > 0 {
            let success_rate = stats.times_succeeded as f64 / total_outcomes as f64;
            if success_rate < 0.4 {
                score *= 0.5;
                diagnostics.push(format!(
                    "Low success rate: {:.0}% ({} success, {} fail)",
                    success_rate * 100.0,
                    stats.times_succeeded,
                    stats.times_failed,
                ));
            } else if success_rate < 0.7 {
                score *= 0.85;
                diagnostics.push(format!(
                    "Moderate success rate: {:.0}%",
                    success_rate * 100.0,
                ));
            }
        }

        // Factor 2b: zero-success clamp — a skill loaded ≥3 times that has
        // NEVER loaded cleanly is broken, not merely unlucky. Without this
        // clamp the Relevance(×0.6) and Success(×0.5) penalties cannot push
        // the score below the Retire threshold (<0.2), making auto-retire
        // unreachable from mechanical data alone.
        if stats.times_loaded >= 3 && stats.times_succeeded == 0 {
            score *= 0.3;
            diagnostics.push(format!(
                "Never succeeded in {} loads — likely broken",
                stats.times_loaded
            ));
        }

        // Factor 3: Version staleness (old skills may be outdated)
        if stats.version < 2 && stats.times_loaded > 10 {
            score *= 0.95;
            diagnostics.push("Skill has not been improved despite heavy usage".into());
        }

        // Clamp score
        score = score.clamp(0.0, 1.0);

        // Determine grade and suggested action
        let (grade, suggested_action) = if score >= 0.8 {
            (SkillGrade::Excellent, SuggestedAction::None)
        } else if score >= 0.6 {
            (SkillGrade::Good, SuggestedAction::MinorTweak)
        } else if score >= 0.4 {
            (SkillGrade::NeedsImprovement, SuggestedAction::Improve)
        } else if score >= 0.2 {
            (SkillGrade::Poor, SuggestedAction::MajorRevision)
        } else {
            (SkillGrade::Critical, SuggestedAction::Retire)
        };

        if diagnostics.is_empty() {
            diagnostics.push("Skill performing within acceptable parameters".into());
        }

        SkillEvaluation {
            skill_name: skill_name.to_string(),
            score,
            grade,
            diagnostics,
            suggested_action,
        }
    }

    /// Stage 3: Generate improvement suggestions for a skill based on
    /// its evaluation grade.
    pub async fn suggest_improvements(&self, skill_name: &str) -> Vec<ImprovementSuggestion> {
        let evaluation = self.evaluate_skill(skill_name).await;
        let mut suggestions = Vec::new();

        if matches!(
            evaluation.suggested_action,
            SuggestedAction::None | SuggestedAction::MinorTweak
        ) {
            return suggestions; // nothing to improve
        }

        // Grade-based suggestions: the trajectory-derived failure pattern
        // analysis was removed — the in-memory trajectory buffer it read was
        // never populated, so those branches could never fire (wire-or-remove).

        // Suggestion 1: Based on grade
        match evaluation.grade {
            SkillGrade::NeedsImprovement => {
                suggestions.push(ImprovementSuggestion {
                    priority: 1,
                    category: "performance".into(),
                    description: format!(
                        "Skill '{}' has moderate effectiveness (score {:.2}). Review trigger conditions to reduce false positives.",
                        skill_name, evaluation.score
                    ),
                });
            }
            SkillGrade::Poor => {
                suggestions.push(ImprovementSuggestion {
                    priority: 2,
                    category: "relevance".into(),
                    description: format!(
                        "Skill '{}' is underperforming (score {:.2}). Consider narrowing scope or improving instructions.",
                        skill_name, evaluation.score
                    ),
                });
            }
            SkillGrade::Critical => {
                suggestions.push(ImprovementSuggestion {
                    priority: 3,
                    category: "retirement".into(),
                    description: format!(
                        "Skill '{}' is critically ineffective (score {:.2}). Recommend retirement or complete rewrite.",
                        skill_name, evaluation.score
                    ),
                });
            }
            _ => {}
        }

        // Diagnostics-based suggestions (formerly "Suggestion 4"; the
        // trajectory-derived "tool_usage" and "scope" suggestions were
        // removed with the never-populated in-memory trajectory buffer).
        for diag in &evaluation.diagnostics {
            if diag.contains("relevance") {
                suggestions.push(ImprovementSuggestion {
                    priority: 2,
                    category: "trigger".into(),
                    description:
                        "Improve trigger condition specificity to reduce irrelevant activations"
                            .into(),
                });
            }
            if diag.contains("success rate") {
                suggestions.push(ImprovementSuggestion {
                    priority: 2,
                    category: "instructions".into(),
                    description:
                        "Strengthen step-by-step instructions to improve execution success rate"
                            .into(),
                });
            }
        }

        suggestions.sort_by_key(|a| std::cmp::Reverse(a.priority));
        suggestions
    }

    // Stage 4: Validate a skill's integrity — removed as dead code (#669).

    /// Stage 5: Retire a persistently poor skill.
    ///
    /// Marks the skill as retired (skipped during skill loading) and writes
    /// a retirement notice into the skill file. Can be un-retired later.
    pub async fn retire_skill(&self, skill_name: &str, reason: &str) -> Result<(), String> {
        // Update stats
        {
            let mut stats_lock = self.skill_stats.lock().await;
            if let Some(stats) = stats_lock.get_mut(skill_name) {
                stats.retired = true;
                stats.retired_reason = Some(reason.to_string());
            } else {
                let mut stats = SkillStats::new(skill_name);
                stats.retired = true;
                stats.retired_reason = Some(reason.to_string());
                stats_lock.insert(skill_name.to_string(), stats);
            }
        }

        if !is_safe_skill_name(skill_name) {
            return Err(format!("Invalid skill name: {}", skill_name));
        }
        // Persist retirement notice in skill file
        let skill_path = self.skills_dir.join(format!("{}.md", skill_name));
        let notice = format!(
            "\n\n---\n> ⚠️ **RETIRED** (auto-disabled on {})\n> Reason: {}\n> To re-enable: remove this notice and set `retired: false` in stats.\n",
            chrono::Utc::now().format("%Y-%m-%d"),
            reason,
        );
        tokio::task::spawn_blocking(move || {
            if !skill_path.exists() {
                return;
            }
            if let Ok(content) = std::fs::read_to_string(&skill_path) {
                if let Err(e) = std::fs::write(&skill_path, format!("{}{}", content, notice)) {
                    crate::log_lifecycle!(
                        warn,
                        "[evolution] WARNING: could not write retirement notice to {}: {}",
                        skill_path.display(),
                        e
                    );
                }
            }
        })
        .await
        .unwrap_or_else(|e| {
            crate::log_lifecycle!(
                warn,
                "[evolution] WARNING: retirement notice task failed: {}",
                e
            );
        });

        // Save updated stats
        if let Err(e) = self.save_stats().await {
            crate::log_lifecycle!(
                warn,
                "[evolution] WARNING: could not persist skill stats: {}",
                e
            );
        }

        Ok(())
    }

    /// Un-retire a previously retired skill.
    pub async fn unretire_skill(&self, skill_name: &str) -> Result<(), String> {
        {
            let mut stats_lock = self.skill_stats.lock().await;
            if let Some(stats) = stats_lock.get_mut(skill_name) {
                stats.retired = false;
                stats.retired_reason = None;
            }
        }
        if let Err(e) = self.save_stats().await {
            crate::log_lifecycle!(
                warn,
                "[evolution] WARNING: could not persist skill stats: {}",
                e
            );
        }
        Ok(())
    }

    /// Run the full evaluation-improvement cycle for all skills.
    ///
    /// Called periodically (e.g., every 10 sessions) to auto-improve the skill set.
    /// Returns a summary of actions taken.
    pub async fn run_improvement_cycle(&self) -> ImprovementCycleReport {
        let mut report = ImprovementCycleReport {
            skills_evaluated: 0,
            skills_improved: 0,
            skills_retired: 0,
            actions: Vec::new(),
        };

        let skill_names: Vec<String> = {
            let stats = self.skill_stats.lock().await;
            stats.keys().cloned().collect()
        };

        for name in &skill_names {
            let evaluation = self.evaluate_skill(name).await;
            report.skills_evaluated += 1;

            match evaluation.suggested_action {
                SuggestedAction::Retire => {
                    let reason = format!(
                        "Auto-retired: score {:.2}, grade {:?}",
                        evaluation.score, evaluation.grade
                    );
                    let _ = self.retire_skill(name, &reason).await;
                    report.skills_retired += 1;
                    report
                        .actions
                        .push(format!("RETIRE: {} ({})", name, reason));
                }
                SuggestedAction::MajorRevision | SuggestedAction::Improve => {
                    report.skills_improved += 1;
                    let suggestions = self.suggest_improvements(name).await;
                    let sug_summary: Vec<String> = suggestions
                        .iter()
                        .take(3)
                        .map(|s| format!("[{}] {}", s.category, s.description))
                        .collect();
                    report.actions.push(format!(
                        "IMPROVE: {} — {} suggestions: {}",
                        name,
                        suggestions.len(),
                        sug_summary.join("; "),
                    ));
                }
                SuggestedAction::MinorTweak => {
                    report.actions.push(format!(
                        "TWEAK: {} (score {:.2}, acceptable)",
                        name, evaluation.score,
                    ));
                }
                SuggestedAction::None => {
                    // Skill is healthy, no action needed
                }
            }
        }

        report
    }

    /// Helper: get or create stats for a skill.
    async fn get_or_create_stats(&self, skill_name: &str) -> SkillStats {
        let mut stats = self.skill_stats.lock().await;
        stats
            .entry(skill_name.to_string())
            .or_insert_with(|| SkillStats::new(skill_name))
            .clone()
    }

    /// Record a skill invocation outcome (success or failure).
    ///
    /// "Success" is mechanical: the skill file was found and loaded. Every
    /// named load counts toward `times_loaded` (the improvement cycle's
    /// data-sufficiency gate needs ≥3), a successful load also counts as
    /// "relevant" (best mechanical proxy — actual task impact is
    /// unobservable here), and a failed load counts only as a failure.
    pub async fn record_skill_outcome(&self, skill_name: &str, success: bool) {
        let mut stats = self.skill_stats.lock().await;
        let entry = stats
            .entry(skill_name.to_string())
            .or_insert_with(|| SkillStats::new(skill_name));
        entry.times_loaded += 1;
        if success {
            entry.times_relevant += 1;
            entry.times_succeeded += 1;
        } else {
            entry.times_failed += 1;
        }
        entry.last_used = Some(chrono::Utc::now().to_rfc3339());
        drop(stats);
        if let Err(e) = self.save_stats().await {
            crate::log_lifecycle!(
                warn,
                "[evolution] WARNING: could not persist skill stats: {}",
                e
            );
        }
    }

    /// Persist skill stats to disk.
    ///
    /// The stats-map guard never crosses blocking file I/O (§3.D), but
    /// serialize+write still runs as one exclusion unit under
    /// `stats_write_lock` (a tokio Mutex, so the await-spanned blocking
    /// write is fine): holding only the map guard while writing would let
    /// two concurrent updaters land writes out of order and quietly commit
    /// an older snapshot over a newer one.
    ///
    /// # Cancellation caveat
    ///
    /// Inherent to `spawn_blocking`: if this future is dropped while its
    /// blocking write is in flight, the write guard is released but the
    /// detached write is **not** cancelled — a later save can complete before
    /// the orphaned one lands, and the older snapshot can then win on disk.
    /// Callers that drop save futures accept the recovery contract "the next
    /// successful save converges the file"; the ordering guarantee holds
    /// only between saves that run to completion.
    async fn save_stats(&self) -> Result<(), String> {
        let _write = self.stats_write_lock.lock().await;
        let json = {
            let stats = self.skill_stats.lock().await;
            serde_json::to_string_pretty(&*stats)
                .map_err(|e| format!("Failed to serialize stats: {}", e))?
        };
        let stats_path = self.skills_dir.join(SKILL_STATS_FILE);
        tokio::task::spawn_blocking(move || {
            std::fs::write(&stats_path, json).map_err(|e| format!("Failed to write stats: {}", e))
        })
        .await
        .map_err(|e| format!("Failed to write stats: {}", e))?
    }
}

/// Load persisted skill stats (best effort): a missing or corrupt file
/// yields an empty map, never an error — stats are advisory data.
fn load_skill_stats(skills_dir: &Path) -> std::collections::HashMap<String, SkillStats> {
    std::fs::read_to_string(skills_dir.join(SKILL_STATS_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Stable label for an outcome in `TrajectoryStats::by_outcome`.
fn trajectory_outcome_key(outcome: &TrajectoryOutcome) -> &'static str {
    match outcome {
        TrajectoryOutcome::Completed { .. } => "completed",
        TrajectoryOutcome::MaxTurns => "max_turns",
        TrajectoryOutcome::Aborted => "aborted",
        TrajectoryOutcome::Error { .. } => "error",
    }
}

fn redact_training_text(text: &str) -> String {
    static PATH_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = PATH_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:/home/|/Users/|[A-Za-z]:\\Users\\)[^\s]+").expect("valid regex")
    });
    re.replace_all(&crate::engine::security::redact_secrets(text), "[REDACTED]")
        .into_owned()
}

/// Mask credentials in every free-text field of a trajectory **before** it is
/// serialized to the store.
///
/// This is the write-time half of the split documented in the module header:
/// secrets never reach disk; paths are left alone (they are useful when
/// inspecting trajectories locally) and stripped only on export. Callers are
/// expected to have masked already — re-running
/// [`crate::engine::security::redact_secrets`] is effectively idempotent and
/// makes the on-disk invariant hold regardless of caller.
fn scrub_trajectory_secrets(trajectory: &mut Trajectory) {
    use crate::engine::security::redact_secrets;
    trajectory.user_prompt = redact_secrets(&trajectory.user_prompt);
    for action in &mut trajectory.assistant_actions {
        action.input_summary = redact_secrets(&action.input_summary);
        action.output_summary = redact_secrets(&action.output_summary);
    }
    if let TrajectoryOutcome::Completed { final_text_preview } = &mut trajectory.outcome {
        *final_text_preview = redact_secrets(final_text_preview);
    }
    if let TrajectoryOutcome::Error { message, .. } = &mut trajectory.outcome {
        *message = redact_secrets(message);
    }
}

/// Canonical form of a prompt, used for `pair_id`: collapsed whitespace,
/// lowercased. Two prompts that differ only in layout or case are the same
/// question and must pair together.
fn normalise_prompt(prompt: &str) -> String {
    prompt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Stable `pair_id` for a normalised prompt: first 16 hex chars of its SHA-256.
///
/// Stable across processes, runs and machines — unlike a `DefaultHasher`,
/// whose output is only meaningful inside one build.
fn prompt_pair_id(normalised_prompt: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(normalised_prompt.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Load every readable skill candidate in `dir`, newest first.
///
/// Ordering key is `created_at` (the candidate's own timestamp, RFC3339 with
/// sub-second precision) descending, with the filename as a deterministic
/// tie-break — `read_dir` order is arbitrary, which is why the list used to
/// surface useless candidates first. The path is returned alongside so the
/// sweep can delete exactly what it ordered.
fn load_candidates_newest_first(dir: &Path) -> Vec<(SkillCandidate, PathBuf)> {
    let mut candidates: Vec<(SkillCandidate, PathBuf)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return candidates;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.extension().is_some_and(|e| e == "json") {
            continue;
        }
        if let Ok(content) = std::fs::read_to_string(&path) {
            if let Ok(candidate) = serde_json::from_str::<SkillCandidate>(&content) {
                candidates.push((candidate, path));
            }
        }
    }
    candidates.sort_by(|(a, path_a), (b, path_b)| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| path_b.file_name().cmp(&path_a.file_name()))
    });
    candidates
}

/// Delete the oldest candidates in `dir` beyond `cap`, keeping the newest.
///
/// A candidate is only ever deleted once there are at least `cap + 1` of them,
/// so nothing newer than the cap is ever removed. Best-effort: failures are
/// ignored (this runs on a save path and must never take the save down).
fn sweep_skill_candidates(dir: &Path, cap: usize) {
    for (_, path) in load_candidates_newest_first(dir).into_iter().skip(cap) {
        let _ = std::fs::remove_file(&path);
    }
}

/// Validate a skill name before using it in a filesystem path.
/// Only ASCII letters, digits, '-' and '_' are allowed (max 80 chars),
/// which rules out path traversal and absolute-path injection.
pub fn is_safe_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

/// Extract plain text from a serde_json::Value that could be a string or
/// an array of content blocks (Claude API format).
fn extract_text_from_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => {
            let mut texts = Vec::new();
            for block in blocks {
                if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                    texts.push(text.to_string());
                }
            }
            texts.join(" ")
        }
        _ => String::new(),
    }
}

/// Simple slugify: lowercase, replace non-alphanumeric with hyphens, trim.
fn slugify(s: &str) -> String {
    let slug: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_lowercase();
    // Collapse multiple hyphens
    let mut result = String::new();
    let mut prev_hyphen = false;
    for c in slug.chars() {
        if c == '-' {
            if !prev_hyphen {
                result.push(c);
            }
            prev_hyphen = true;
        } else {
            result.push(c);
            prev_hyphen = false;
        }
    }
    // Byte-capped, boundary-safe: the slug keeps Unicode alphanumerics, so a
    // raw `truncate(60)` aborted the daemon when byte 60 landed inside a
    // multi-byte char (59 ASCII chars + "ş" is exactly that case; audit #665–#676 defect C).
    crate::text_util::truncate_utf8_bytes(&mut result, 60);
    if result.is_empty() {
        "auto-skill".to_string()
    } else {
        result
    }
}

/// Bound `trajectories.jsonl` growth, by **bytes**.
///
/// Trims whole records from the tail (oldest first) until the serialized file
/// fits under `byte_budget`, with `max_records` as a secondary safety cap for
/// stores of tiny records. Records are kept whole — a half-line would corrupt
/// the JSONL contract — so the newest record survives even when it alone
/// exceeds the budget.
///
/// Returns without touching the file when it is already under budget: that is
/// the whole point. The previous version gated on size but trimmed by line
/// count, so a store of 500 ~10 KB records (5 MB) was permanently over the
/// gate and was read, parsed, re-joined and rewritten on *every* recorded
/// query.
fn compact_trajectories_if_needed(
    traj_path: &std::path::Path,
    max_records: usize,
    byte_budget: u64,
) {
    let Ok(meta) = std::fs::metadata(traj_path) else {
        return;
    };
    if meta.len() <= byte_budget {
        return;
    }
    let Ok(content) = std::fs::read_to_string(traj_path) else {
        return;
    };
    let lines: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();

    // Walk backwards, keeping the newest records while they still fit.
    let mut keep_from = lines.len();
    let mut kept_bytes: u64 = 0;
    let mut kept = 0usize;
    while keep_from > 0 && kept < max_records {
        let line_bytes = lines[keep_from - 1].len() as u64 + 1; // + '\n'
        if kept_bytes + line_bytes > byte_budget {
            break;
        }
        kept_bytes += line_bytes;
        kept += 1;
        keep_from -= 1;
    }
    // Always keep at least the newest record: dropping everything would lose
    // the run we were just asked to record.
    if kept == 0 {
        keep_from = lines.len() - 1;
    }
    if keep_from == 0 {
        return; // nothing to trim
    }

    let tmp_path = traj_path.with_extension("jsonl.tmp");
    if std::fs::write(&tmp_path, lines[keep_from..].join("\n") + "\n").is_ok() {
        let _ = std::fs::rename(&tmp_path, traj_path);
    }
}

#[cfg(test)]
mod training_export_tests {
    use super::{is_safe_skill_name, redact_training_text, slugify};

    #[test]
    fn training_export_redacts_credentials_and_paths() {
        let r = redact_training_text("Bearer abc123 token=secret /home/a/x sk-test-secret-value");
        for s in ["abc123", "secret", "sk-test-secret-value", "/home/a"] {
            assert!(!r.contains(s));
        }
        assert_eq!(
            redact_training_text("/Users/b/x C:\\Users\\c\\y"),
            "[REDACTED] [REDACTED]"
        );
    }

    #[test]
    fn skill_names_cannot_escape_the_skills_directory() {
        assert!(is_safe_skill_name("safe-skill_1"));
        assert!(!is_safe_skill_name("../outside"));
        assert!(!is_safe_skill_name("skill.md"));
        assert!(!is_safe_skill_name(""));
    }

    /// Audit #665-#676 defect C: the slug keeps Unicode alphanumerics, so 59
    /// ASCII chars followed by a 2-byte letter is 61 bytes and byte 60 is
    /// mid-codepoint. The cap used to be a raw `String::truncate(60)`, which
    /// asserts `is_char_boundary` and took the daemon down (`panic = "abort"`).
    /// The input is the recorded prompt (`:499`), which a team or sub-agent
    /// run can have the model author.
    #[test]
    fn slug_cap_does_not_split_a_multibyte_char() {
        // 39 ASCII + 11 "ş" is the reachable shape: 50 chars (the projection
        // at `:499`) and 61 bytes, so byte 60 is mid-codepoint.
        let slug = slugify(&format!("{}{}", "a".repeat(39), "ş".repeat(11)));
        assert!(slug.len() <= 60, "slug must stay within its cap: {slug:?}");
        assert!(
            slug.is_char_boundary(slug.len()),
            "slug must end on a char boundary"
        );
        assert_eq!(
            slug,
            format!("{}{}", "a".repeat(39), "ş".repeat(10)),
            "the cut char is dropped, not split"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hermetic engine writing under a unique temp dir (never ~/.kervan).
    fn test_engine() -> (EvolutionEngine, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("kervan-evo-test-{}", uuid::Uuid::new_v4()));
        (EvolutionEngine::with_base_dir(base.clone()), base)
    }

    #[tokio::test]
    async fn error_trajectory_is_recorded_and_rateable() {
        let (engine, base) = test_engine();

        engine
            .record_trajectory(Trajectory {
                id: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                cwd: "/tmp".to_string(),
                user_prompt: "run the flaky deploy".to_string(),
                assistant_actions: vec![TrajectoryAction {
                    tool_name: "Bash".to_string(),
                    input_summary: "deploy.sh".to_string(),
                    output_summary: "boom".to_string(),
                    is_error: true,
                }],
                outcome: TrajectoryOutcome::Error {
                    code: "api_error".to_string(),
                    message: "boom".to_string(),
                },
                tool_count: 1,
                duration_ms: 1234,
                user_rating: None,
                schema_version: TRAJECTORY_SCHEMA_VERSION,
                agent_label: None,
                parent_turn_id: None,
                session_id: None,
                team_id: None,
                task_id: None,
            })
            .await;

        engine
            .rate_last_trajectory(None, TrajectoryRating::Bad)
            .await
            .unwrap();

        let content = std::fs::read_to_string(base.join(TRAJECTORY_FILE)).unwrap();
        let last = content.lines().last().unwrap();
        let traj: Trajectory = serde_json::from_str(last).unwrap();
        assert!(
            matches!(traj.outcome, TrajectoryOutcome::Error { ref code, .. } if code == "api_error")
        );
        assert!(matches!(traj.user_rating, Some(TrajectoryRating::Bad)));
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn skill_outcomes_feed_stats_and_persist_across_engines() {
        let (engine, base) = test_engine();
        std::fs::create_dir_all(base.join("skills")).unwrap();
        engine.record_skill_outcome("deploy", true).await;
        engine.record_skill_outcome("deploy", true).await;
        engine.record_skill_outcome("deploy", false).await;

        let stats_path = base.join("skills").join(SKILL_STATS_FILE);
        let saved: std::collections::HashMap<String, SkillStats> =
            serde_json::from_str(&std::fs::read_to_string(&stats_path).unwrap()).unwrap();
        let deploy = saved.get("deploy").unwrap();
        assert_eq!(deploy.times_loaded, 3);
        assert_eq!(deploy.times_relevant, 2);
        assert_eq!(deploy.times_succeeded, 2);
        assert_eq!(deploy.times_failed, 1);

        // A fresh engine over the same dir resumes the accumulated stats.
        let engine2 = EvolutionEngine::with_base_dir(base.clone());
        let resumed = engine2.get_or_create_stats("deploy").await;
        assert_eq!(resumed.times_loaded, 3);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn corrupt_skill_stats_falls_back_to_empty() {
        let (engine, base) = test_engine();
        std::fs::create_dir_all(base.join("skills")).unwrap();
        std::fs::write(base.join("skills").join(SKILL_STATS_FILE), "not json{").unwrap();
        let stats = engine.get_or_create_stats("any").await;
        assert_eq!(stats.times_loaded, 0);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn improvement_cycle_retires_consistently_failing_skill() {
        let (engine, base) = test_engine();
        std::fs::create_dir_all(base.join("skills")).unwrap();
        let skill_path = base.join("skills").join("flaky.md");
        std::fs::write(&skill_path, "# flaky skill").unwrap();
        for _ in 0..3 {
            engine.record_skill_outcome("flaky", false).await;
        }

        let report = engine.run_improvement_cycle().await;
        assert_eq!(report.skills_evaluated, 1);
        assert_eq!(report.skills_retired, 1);

        let stats = engine.get_or_create_stats("flaky").await;
        assert!(stats.retired);
        let content = std::fs::read_to_string(&skill_path).unwrap();
        assert!(content.contains("RETIRED"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn prompt_fragment_consumes_pending_review_once() {
        let (engine, base) = test_engine();
        std::fs::create_dir_all(&base).unwrap();
        let review_path = base.join(PENDING_REVIEW_FILE);
        std::fs::write(
            &review_path,
            serde_json::json!({
                "session_id": "s1",
                "turn_count": 4,
                "user_topics": ["deploy pipeline"],
                "tools_used": ["Bash"],
                "errors_count": 1,
                "skills_used": []
            })
            .to_string(),
        )
        .unwrap();

        let fragment = engine
            .build_prompt_fragment(std::path::Path::new("/tmp"))
            .await;
        let fragment = fragment.expect("review must produce a fragment");
        assert!(fragment.contains("Last Session Review"));
        assert!(fragment.contains("deploy pipeline"));
        // Consumed: the file is gone and a second read yields no review.
        assert!(!review_path.exists());
        let second = engine
            .build_prompt_fragment(std::path::Path::new("/tmp"))
            .await;
        assert!(second.is_none());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn compact_trajectories_if_needed_trims_to_max_lines_when_over_threshold() {
        let dir = std::env::temp_dir().join(format!(
            "kervan_traj_compact_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("trajectories.jsonl");

        // Write 10 lines, ~120 bytes total; threshold 50 bytes, max_lines 4.
        let lines: Vec<String> = (0..10).map(|i| format!("{{\"idx\":{i}}}")).collect();
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();

        super::compact_trajectories_if_needed(&path, 4, 50);

        let after = std::fs::read_to_string(&path).unwrap();
        let kept: Vec<&str> = after.lines().collect();
        assert_eq!(kept.len(), 4);
        assert_eq!(kept[0], "{\"idx\":6}");
        assert_eq!(kept[3], "{\"idx\":9}");

        let _ = std::fs::remove_dir_all(dir);
    }

    // -----------------------------------------------------------------------
    // #381 — trajectory store: byte-bounded compaction, write-time masking,
    // zero-tool skip, candidate bound, honest export shape + summary.
    // -----------------------------------------------------------------------

    /// Temp directory that is never `~/.kervan`.
    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("kervan-evo-{}-{}", tag, uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Minimal recorded run: `tool_count` successful Bash actions.
    ///
    /// Written at the current schema version but with no attribution — the
    /// shape a run produced before #382 wired the config through.
    fn trajectory_with(prompt: &str, tool_count: usize, outcome: TrajectoryOutcome) -> Trajectory {
        Trajectory {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            cwd: "/tmp".to_string(),
            user_prompt: prompt.to_string(),
            assistant_actions: (0..tool_count)
                .map(|i| TrajectoryAction {
                    tool_name: "Bash".to_string(),
                    input_summary: format!("echo {i}"),
                    output_summary: "ok".to_string(),
                    is_error: false,
                })
                .collect(),
            outcome,
            tool_count,
            duration_ms: 42,
            user_rating: None,
            schema_version: TRAJECTORY_SCHEMA_VERSION,
            agent_label: None,
            parent_turn_id: None,
            session_id: None,
            team_id: None,
            task_id: None,
        }
    }

    fn candidate_with(name: &str, created_at: &str) -> SkillCandidate {
        SkillCandidate {
            name: name.to_string(),
            description: format!("candidate {name}"),
            trigger_pattern: "when testing".to_string(),
            procedure: "1. do the thing".to_string(),
            source_trajectory_id: "traj-1".to_string(),
            created_at: created_at.to_string(),
        }
    }

    fn candidate_names_in(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    /// (#381.1) A store of ~10 KB records stays under the byte budget no matter
    /// how many times it is appended to.
    #[tokio::test]
    async fn byte_budget_bounds_the_store_across_many_appends() {
        let (engine, base) = test_engine();
        let big_payload = "x".repeat(10_000);
        let appends = 80; // 80 × ~10 KB ≈ 800 KB appended into a 256 KB budget

        for i in 0..appends {
            let mut traj = trajectory_with(&format!("prompt {i}"), 1, TrajectoryOutcome::Aborted);
            traj.assistant_actions[0].input_summary = big_payload.clone();
            engine.record_trajectory(traj).await;
        }

        let traj_path = base.join(TRAJECTORY_FILE);
        let len = std::fs::metadata(&traj_path).unwrap().len();
        assert!(
            len <= TRAJECTORY_BYTE_BUDGET,
            "store is {len} bytes, over the {TRAJECTORY_BYTE_BUDGET} byte budget"
        );

        // Records are trimmed whole: every surviving line must still parse, and
        // the newest run must be the one that is still there.
        let content = std::fs::read_to_string(&traj_path).unwrap();
        let stored: Vec<Trajectory> = content
            .lines()
            .map(|l| serde_json::from_str(l).expect("compaction must keep whole JSONL records"))
            .collect();
        assert!(
            !stored.is_empty() && stored.len() < appends,
            "expected a trimmed but non-empty store, got {} records",
            stored.len()
        );
        assert_eq!(
            stored.last().unwrap().user_prompt,
            format!("prompt {}", appends - 1),
            "the newest run must survive compaction"
        );

        let _ = std::fs::remove_dir_all(base);
    }

    /// (#381.1) An under-budget store is not rewritten at all — not just
    /// "rewritten with the same bytes". A rewrite goes through tmp + rename, so
    /// both mtime and inode would move.
    #[test]
    fn under_budget_store_is_not_rewritten() {
        let dir = temp_dir("no-rewrite");
        let path = dir.join(TRAJECTORY_FILE);
        let original = "{\"a\":1}\n{\"b\":2}\n";
        std::fs::write(&path, original).unwrap();

        let before = std::fs::metadata(&path).unwrap();
        // Make sure a rewrite would be visible even at coarse mtime granularity.
        std::thread::sleep(std::time::Duration::from_millis(25));

        super::compact_trajectories_if_needed(
            &path,
            TRAJECTORY_MAX_RECORDS,
            TRAJECTORY_BYTE_BUDGET,
        );

        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(
            before.modified().unwrap(),
            after.modified().unwrap(),
            "an under-budget store must not be rewritten (mtime changed)"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                before.ino(),
                after.ino(),
                "an under-budget store must not be rewritten via tmp+rename (inode changed)"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// (#381.1) A single record larger than the whole budget is still kept —
    /// trimming to zero records would throw away the run just recorded.
    #[test]
    fn compaction_keeps_the_newest_record_even_when_it_alone_exceeds_the_budget() {
        let dir = temp_dir("oversized-record");
        let path = dir.join(TRAJECTORY_FILE);
        std::fs::write(&path, "{\"a\":1}\n{\"huge\":\"xxxxxxxxxx\"}\n").unwrap();

        super::compact_trajectories_if_needed(&path, TRAJECTORY_MAX_RECORDS, 5);

        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after, "{\"huge\":\"xxxxxxxxxx\"}\n");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// (#381.2) Secrets are masked before the bytes hit disk — asserted on the
    /// file contents, not on an in-memory struct.
    #[tokio::test]
    async fn secrets_are_masked_before_bytes_reach_disk() {
        let (engine, base) = test_engine();

        let api_key = format!("api_key={}", "SUPERSECRET");
        let openai = format!("sk-{}", "deadbeef".repeat(4)); // 32 chars, matches sk-…
        let bearer = "Bearer abc123def456ghi789".to_string();
        let github = format!("ghp_{}", "Ab1".repeat(12)); // exactly 36 chars

        let mut traj = trajectory_with("unused", 1, TrajectoryOutcome::Aborted);
        traj.user_prompt = format!("call the api with {api_key}");
        traj.assistant_actions[0].input_summary = format!("{api_key} {openai} {bearer} {github}");
        traj.assistant_actions[0].output_summary = openai.clone();
        engine.record_trajectory(traj).await;

        // Read the bytes that actually landed on disk.
        let on_disk = std::fs::read(base.join(TRAJECTORY_FILE)).unwrap();
        let text = String::from_utf8_lossy(&on_disk).to_string();

        // Sample credentials, never echoed (CodeQL rust/cleartext-logging).
        for secret in "SUPERSECRET deadbeef abc123def456ghi789 ghp_ sk-".split(' ') {
            assert!(!text.contains(secret), "sample credential survived: {text}");
        }
        assert!(!text.contains("Bearer"), "Bearer token survived: {text}");
        assert!(
            text.contains("[REDACTED]"),
            "expected masking markers: {text}"
        );

        let _ = std::fs::remove_dir_all(base);
    }

    /// (#381.3) A run with no tool calls carries no signal and is not stored;
    /// an `Aborted` run that did call tools is diagnostic and is stored.
    #[tokio::test]
    async fn zero_tool_runs_are_not_recorded_but_aborted_runs_with_tools_are() {
        let (engine, base) = test_engine();
        let traj_path = base.join(TRAJECTORY_FILE);

        engine
            .record_trajectory(trajectory_with(
                "just chatting, no tools",
                0,
                TrajectoryOutcome::Completed {
                    final_text_preview: "done".to_string(),
                },
            ))
            .await;

        let stored_after_chat = std::fs::read_to_string(&traj_path).unwrap_or_default();
        assert!(
            stored_after_chat.trim().is_empty(),
            "a zero-tool run must not be recorded, found: {stored_after_chat}"
        );

        engine
            .record_trajectory(trajectory_with(
                "ctrl-c mid task",
                1,
                TrajectoryOutcome::Aborted,
            ))
            .await;

        let content = std::fs::read_to_string(&traj_path).unwrap();
        let stored: Vec<Trajectory> = content
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(stored.len(), 1, "the aborted run with tools must be kept");
        assert!(matches!(stored[0].outcome, TrajectoryOutcome::Aborted));
        assert_eq!(stored[0].tool_count, 1);

        let _ = std::fs::remove_dir_all(base);
    }

    /// (#381.4) The sweep keeps the newest N candidates and never deletes one
    /// that is inside the cap.
    #[test]
    fn candidate_sweep_keeps_the_newest_n() {
        let dir = temp_dir("candidate-sweep");
        for (i, day) in [
            "2020-01-01",
            "2020-01-02",
            "2020-01-03",
            "2020-01-04",
            "2020-01-05",
        ]
        .iter()
        .enumerate()
        {
            let candidate = candidate_with(&format!("cand-{i}"), &format!("{day}T00:00:00+00:00"));
            let json = serde_json::to_string_pretty(&candidate).unwrap();
            std::fs::write(dir.join(format!("cand-{i}.json")), json).unwrap();
        }

        super::sweep_skill_candidates(&dir, 3);

        assert_eq!(
            candidate_names_in(&dir),
            vec![
                "cand-2.json".to_string(),
                "cand-3.json".to_string(),
                "cand-4.json".to_string()
            ],
            "the newest 3 candidates must survive"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    /// (#381.4) `list_candidates` is newest-first, not `read_dir` order.
    #[tokio::test]
    async fn list_candidates_is_newest_first() {
        let (engine, base) = test_engine();
        let candidates_dir = base.join("candidates");
        std::fs::create_dir_all(&candidates_dir).unwrap();

        // Deliberately written oldest-name-first so `read_dir` order (arbitrary,
        // often inode order) cannot accidentally look sorted.
        for (name, created_at) in [
            ("oldest", "2020-01-01T00:00:00.000000001+00:00"),
            ("middle", "2021-01-01T00:00:00.000000001+00:00"),
            ("newest", "2022-01-01T00:00:00.000000001+00:00"),
        ] {
            let json = serde_json::to_string_pretty(&candidate_with(name, created_at)).unwrap();
            std::fs::write(candidates_dir.join(format!("{name}.json")), json).unwrap();
        }

        let listed = engine.list_candidates().await;
        let names: Vec<&str> = listed.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["newest", "middle", "oldest"]);

        let _ = std::fs::remove_dir_all(base);
    }

    /// (#381.4) Saving more than the cap leaves exactly the newest
    /// `SKILL_CANDIDATE_CAP` candidates on disk.
    #[tokio::test]
    async fn saving_candidates_bounds_the_directory_to_the_cap() {
        let (engine, base) = test_engine();
        let over = SKILL_CANDIDATE_CAP + 2;
        let base_time = chrono::Utc::now();

        for i in 0..over {
            // Strictly increasing `created_at`, so "newest" is unambiguous.
            let created_at = base_time - chrono::Duration::seconds((over - i) as i64);
            let candidate = candidate_with(&format!("cand-{i:03}"), &created_at.to_rfc3339());
            engine.save_skill_candidate(&base, &candidate).await;
        }

        let names = candidate_names_in(&base.join("candidates"));
        assert_eq!(
            names.len(),
            SKILL_CANDIDATE_CAP,
            "the candidates directory must be capped"
        );
        assert!(!names.contains(&"cand-000.json".to_string()));
        assert!(!names.contains(&"cand-001.json".to_string()));
        assert!(names.contains(&format!("cand-{:03}.json", over - 1)));

        let listed = engine.list_candidates().await;
        assert_eq!(listed.len(), SKILL_CANDIDATE_CAP);
        assert_eq!(
            listed.first().unwrap().name,
            format!("cand-{:03}", over - 1)
        );

        let _ = std::fs::remove_dir_all(base);
    }

    /// (#381.5) `pair_id` is a stable function of the normalised prompt: equal
    /// for the same prompt modulo case/whitespace, different across prompts.
    #[tokio::test]
    async fn export_pair_id_is_stable_for_the_same_normalised_prompt() {
        let (engine, base) = test_engine();

        engine
            .record_trajectory(trajectory_with(
                "Deploy   the PIPELINE",
                1,
                TrajectoryOutcome::Aborted,
            ))
            .await;
        engine
            .record_trajectory(trajectory_with(
                "deploy the pipeline",
                2,
                TrajectoryOutcome::MaxTurns,
            ))
            .await;
        engine
            .record_trajectory(trajectory_with(
                "roll back the pipeline",
                1,
                TrajectoryOutcome::Aborted,
            ))
            .await;

        let rows = engine.export_training_data().await;
        assert_eq!(rows.len(), 3);
        let ids: Vec<&str> = rows
            .iter()
            .map(|r| r.get("pair_id").and_then(Value::as_str).expect("pair_id"))
            .collect();

        assert_eq!(ids[0], ids[1], "same normalised prompt => same pair_id");
        assert_ne!(ids[0], ids[2], "different prompt => different pair_id");
        assert_eq!(ids[0].len(), 16, "pair_id is a 16 hex-char digest");

        // Stable: a second export and a fresh engine over the same store agree,
        // and the value is the documented hash of the normalised prompt.
        let again = engine.export_training_data().await;
        assert_eq!(again[0]["pair_id"].as_str().unwrap(), ids[0]);
        let same_engine = EvolutionEngine::with_base_dir(base.clone());
        let reopened = same_engine.export_training_data().await;
        assert_eq!(reopened[0]["pair_id"].as_str().unwrap(), ids[0]);
        assert_eq!(
            super::prompt_pair_id(&super::normalise_prompt("  deploy THE pipeline  ")),
            ids[0]
        );

        // The rest of the row shape is unchanged.
        for row in &rows {
            for field in ["prompt", "response", "rating", "tool_count", "duration_ms"] {
                assert!(row.get(field).is_some(), "missing field {field}: {row}");
            }
        }

        let _ = std::fs::remove_dir_all(base);
    }

    /// (#381.6) An all-unrated store exports as `neutral` rows and the summary
    /// says so — `rated == 0` instead of silence.
    #[tokio::test]
    async fn export_summary_counts_an_unrated_store() {
        let (engine, base) = test_engine();
        for i in 0..3 {
            engine
                .record_trajectory(trajectory_with(
                    &format!("task {i}"),
                    1,
                    TrajectoryOutcome::Aborted,
                ))
                .await;
        }

        let (rows, summary) = engine.export_training_data_with_summary().await;
        assert_eq!(rows.len(), 3);
        assert_eq!(summary.total, 3);
        assert_eq!(summary.rated, 0, "no /rate has happened yet");
        assert_eq!(summary.chosen, 0);
        assert_eq!(summary.rejected, 0);
        assert_eq!(summary.neutral, 3);
        assert_eq!(summary.distinct_prompts, 3);
        assert!(rows.iter().all(|r| r["rating"] == "neutral"));

        let _ = std::fs::remove_dir_all(base);
    }

    /// (#381.6) Rated rows are counted as chosen/rejected; neutral keeps the
    /// rest. `/rate` semantics are untouched.
    #[tokio::test]
    async fn export_summary_counts_rated_rows() {
        let (engine, base) = test_engine();
        for i in 0..3 {
            engine
                .record_trajectory(trajectory_with(
                    &format!("task {i}"),
                    1,
                    TrajectoryOutcome::Aborted,
                ))
                .await;
        }
        engine
            .rate_last_trajectory(None, TrajectoryRating::Good)
            .await
            .unwrap();

        let (rows, summary) = engine.export_training_data_with_summary().await;
        assert_eq!(rows.len(), 3);
        assert_eq!(summary.total, 3);
        assert_eq!(summary.rated, 1);
        assert_eq!(summary.chosen, 1);
        assert_eq!(summary.rejected, 0);
        assert_eq!(summary.neutral, 2);
        assert_eq!(rows.last().unwrap()["rating"], "chosen");

        let _ = std::fs::remove_dir_all(base);
    }

    /// (#381.6) An empty store is an empty export, not a panic.
    #[tokio::test]
    async fn export_of_an_empty_store_is_empty_and_does_not_panic() {
        let (engine, base) = test_engine();

        let (rows, summary) = engine.export_training_data_with_summary().await;
        assert!(rows.is_empty());
        assert_eq!(summary, TrainingExportSummary::default());
        assert_eq!(summary.total, 0);
        assert_eq!(summary.rated, 0);
        assert!(engine.export_training_data().await.is_empty());

        let _ = std::fs::remove_dir_all(base);
    }

    /// Reading an existing store is unchanged: a legacy line (no new fields)
    /// still parses, and only gains `pair_id` on export.
    #[tokio::test]
    async fn legacy_records_still_parse_and_export() {
        let (engine, base) = test_engine();
        std::fs::create_dir_all(&base).unwrap();
        let legacy = r#"{"id":"legacy-1","timestamp":"2026-10-16T10:00:00+00:00","cwd":"/tmp","user_prompt":"legacy prompt","assistant_actions":[{"tool_name":"Bash","input_summary":"ls","output_summary":"ok","is_error":false}],"outcome":"Aborted","tool_count":1,"duration_ms":7,"user_rating":null}"#;
        std::fs::write(base.join(TRAJECTORY_FILE), format!("{legacy}\n")).unwrap();

        let rows = engine.export_training_data().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["prompt"], "legacy prompt");
        assert_eq!(rows[0]["rating"], "neutral");
        assert!(rows[0].get("pair_id").is_some());

        let _ = std::fs::remove_dir_all(base);
    }

    // ── #382: attribution ────────────────────────────────────────────────

    /// The exact line pre-#382 code wrote (real shape from the operator's
    /// store, prompt truncated). No attribution keys at all.
    const LEGACY_LINE: &str = r#"{"id":"1f0a1c9e-1111-4a2b-9f00-2b7c6d5e4f31","timestamp":"2026-04-02T09:14:03.512841+00:00","cwd":"/home/aristo/Projects/kervan","user_prompt":"implement issue 381 store fixes for trajectory compaction and redaction of…","assistant_actions":[{"tool_name":"Bash","input_summary":"cargo test --lib","output_summary":"ok. 1204 passed","is_error":false}],"outcome":{"Completed":{"final_text_preview":"Done."}},"tool_count":1,"duration_ms":48213,"user_rating":null}"#;

    #[test]
    fn legacy_trajectory_line_deserializes_without_attribution() {
        let traj: Trajectory = serde_json::from_str(LEGACY_LINE)
            .expect("a pre-#382 line must still deserialize (serde defaults)");
        assert_eq!(traj.schema_version, 0, "legacy records are schema 0");
        assert!(traj.agent_label.is_none());
        assert!(traj.parent_turn_id.is_none());
        assert!(traj.session_id.is_none());
        assert!(traj.team_id.is_none());
        assert!(traj.task_id.is_none());
        assert_eq!(traj.tool_count, 1);
        assert!(traj.user_rating.is_none());
        // The same legacy line still produces an export row.
        assert_eq!(redact_training_text("/home/alice/x"), "[REDACTED]");
    }

    #[tokio::test]
    async fn legacy_store_line_still_exports() {
        let (engine, base) = test_engine();
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join(TRAJECTORY_FILE), format!("{LEGACY_LINE}\n")).unwrap();

        let rows = engine.export_training_data().await;
        assert_eq!(rows.len(), 1, "legacy line must still export");
        assert_eq!(rows[0]["rating"], "neutral");

        let stats = engine.trajectory_stats().await;
        assert_eq!(stats.total, 1);
        assert_eq!(stats.unparsable_lines, 0);
        assert_eq!(stats.by_outcome.get("completed"), Some(&1));
        assert!(
            stats.by_agent_label.is_empty(),
            "legacy record has no agent"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// An attributed run carrying one tool action.
    ///
    /// The single action matters: #381's zero-tool skip drops runs with no
    /// tool activity at the store boundary, and these tests are about what a
    /// *recorded* run looks like after #382 stamps attribution on it.
    fn attributed_trajectory(
        agent_label: Option<&str>,
        team_id: Option<&str>,
        session_id: Option<&str>,
        task_id: Option<&str>,
        rating: Option<TrajectoryRating>,
    ) -> Trajectory {
        Trajectory {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            cwd: "/tmp".to_string(),
            user_prompt: "do the thing".to_string(),
            assistant_actions: vec![TrajectoryAction {
                tool_name: "Bash".to_string(),
                input_summary: "echo hi".to_string(),
                output_summary: "hi".to_string(),
                is_error: false,
            }],
            outcome: TrajectoryOutcome::Completed {
                final_text_preview: "done".to_string(),
            },
            tool_count: 1,
            duration_ms: 5,
            user_rating: rating,
            schema_version: TRAJECTORY_SCHEMA_VERSION,
            agent_label: agent_label.map(str::to_string),
            parent_turn_id: Some(7),
            session_id: session_id.map(str::to_string),
            team_id: team_id.map(str::to_string),
            task_id: task_id.map(str::to_string),
        }
    }

    #[test]
    fn attribution_round_trips_through_serialization() {
        let traj = attributed_trajectory(
            Some("sub-agent:builder"),
            Some("team-run-42"),
            Some("sess-9"),
            Some("task-abc123"),
            Some(TrajectoryRating::Good),
        );
        let line = serde_json::to_string(&traj).unwrap();
        let back: Trajectory = serde_json::from_str(&line).unwrap();

        assert_eq!(back.schema_version, TRAJECTORY_SCHEMA_VERSION);
        assert_eq!(back.agent_label.as_deref(), Some("sub-agent:builder"));
        assert_eq!(back.team_id.as_deref(), Some("team-run-42"));
        assert_eq!(back.session_id.as_deref(), Some("sess-9"));
        assert_eq!(back.task_id.as_deref(), Some("task-abc123"));
        assert_eq!(back.parent_turn_id, Some(7));
        assert!(matches!(back.user_rating, Some(TrajectoryRating::Good)));
    }

    #[tokio::test]
    async fn trajectory_stats_aggregate_by_attribution() {
        let (engine, base) = test_engine();
        // Two agents on one team, one rated; plus an unattributed session.
        engine
            .record_trajectory(attributed_trajectory(
                Some("sub-agent:builder"),
                Some("team-1"),
                Some("sess-1"),
                None,
                Some(TrajectoryRating::Good),
            ))
            .await;
        engine
            .record_trajectory(attributed_trajectory(
                Some("sub-agent:builder"),
                Some("team-1"),
                Some("sess-1"),
                None,
                None,
            ))
            .await;
        engine
            .record_trajectory(attributed_trajectory(
                Some("sub-agent:reviewer"),
                Some("team-1"),
                Some("sess-2"),
                None,
                None,
            ))
            .await;
        engine
            .record_trajectory(attributed_trajectory(
                None,
                None,
                Some("sess-3"),
                None,
                None,
            ))
            .await;

        let stats = engine.trajectory_stats().await;
        assert_eq!(stats.total, 4);
        assert_eq!(stats.unparsable_lines, 0);
        assert_eq!(stats.by_outcome.get("completed"), Some(&4));
        assert_eq!(stats.by_agent_label.get("sub-agent:builder"), Some(&2));
        assert_eq!(stats.by_agent_label.get("sub-agent:reviewer"), Some(&1));
        assert_eq!(stats.by_agent_label.len(), 2, "unattributed is not a key");
        assert_eq!(stats.by_team_id.get("team-1"), Some(&3));
        assert_eq!(stats.by_session_id.get("sess-1"), Some(&2));
        assert_eq!(stats.by_session_id.get("sess-2"), Some(&1));
        assert_eq!(stats.by_session_id.get("sess-3"), Some(&1));
        assert_eq!(stats.rated, 1);
        assert!((stats.rated_pct - 25.0).abs() < 1e-9);
        assert!(stats.bytes_on_disk > 0);
        assert!(stats.oldest_timestamp.is_some());
        assert!(stats.newest_timestamp.is_some());
        assert!(stats.oldest_timestamp <= stats.newest_timestamp);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn trajectory_stats_on_empty_store_is_zero_not_error() {
        let (engine, base) = test_engine();
        let stats = engine.trajectory_stats().await;
        assert_eq!(stats.total, 0);
        assert_eq!(stats.rated, 0);
        assert_eq!(stats.rated_pct, 0.0);
        assert_eq!(stats.bytes_on_disk, 0);
        assert!(stats.by_outcome.is_empty());
        assert!(stats.by_agent_label.is_empty());
        assert!(stats.by_team_id.is_empty());
        assert!(stats.by_session_id.is_empty());
        assert!(stats.oldest_timestamp.is_none());
        assert!(stats.newest_timestamp.is_none());
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn export_training_data_to_writes_file_and_returns_counts() {
        let (engine, base) = test_engine();
        engine
            .record_trajectory(attributed_trajectory(
                Some("sub-agent:builder"),
                Some("team-1"),
                Some("sess-1"),
                None,
                Some(TrajectoryRating::Good),
            ))
            .await;
        engine
            .record_trajectory(attributed_trajectory(
                None,
                None,
                Some("sess-2"),
                None,
                None,
            ))
            .await;

        let out = base.join("export").join("training.jsonl");
        let result = engine.export_training_data_to(&out).await.unwrap();
        assert_eq!(result.rows, 2);
        assert_eq!(result.rated_rows, 1);
        assert_eq!(result.path, out.to_string_lossy());

        let written = std::fs::read_to_string(&out).unwrap();
        assert_eq!(written.lines().count(), 2);
        let first: Value = serde_json::from_str(written.lines().next().unwrap()).unwrap();
        assert_eq!(first["rating"], "chosen");
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn export_training_data_to_empty_store_writes_empty_file() {
        let (engine, base) = test_engine();
        let out = base.join("nothing.jsonl");
        let result = engine.export_training_data_to(&out).await.unwrap();
        assert_eq!(result.rows, 0);
        assert_eq!(result.rated_rows, 0);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "");
        let _ = std::fs::remove_dir_all(base);
    }

    // ── #979: `stats_write_lock` serialize+write ordering ─────────────────

    /// (#979) `save_stats` serializes the map *inside* `stats_write_lock`, so
    /// among concurrent updaters the save that acquires the lock last always
    /// serializes the current map, and the file converges to it — the "latest
    /// map wins" guarantee. Two tasks interleave real mutations
    /// (`record_skill_outcome`) with raw map writes and direct `save_stats`
    /// calls; after every save completes the file must still parse (no torn
    /// write), and once both tasks join the bytes on disk must be exactly the
    /// serialization of the engine's live in-memory map.
    ///
    /// What this pins, honestly: removing `stats_write_lock` (or narrowing it
    /// so serialize escapes its span *and* an older write can land after a
    /// newer one) fails this test near-deterministically — the per-save parse
    /// check trips on a torn write whenever a sibling's blocking write is in
    /// flight, and the final-bytes assertion fails on the older-over-newer
    /// inversion. What it cannot pin: a refactor that hoists serialization
    /// out of the lock span but keeps writes mutually exclusive. On the
    /// current-thread runtime tokio's FIFO-fair mutex plus the no-yield
    /// serialize-then-acquire sequence makes serialize order == acquire order
    /// == write order, so the hoist variant stays green here — its regression
    /// (a worker preempted between serialize and acquire on the daemon's
    /// multi-thread runtime) is unobservable from a single-threaded test.
    /// The parse check itself is race-free only because `#[tokio::test]`
    /// defaults to the current-thread flavor and the read runs before any
    /// yield: at read time this task holds no lock, but no sibling can be
    /// polled into `save_stats` between the save's completion and the read,
    /// so no blocking write can be in flight. Flipping the flavor to
    /// `multi_thread` would remove that guarantee and make this test flaky —
    /// the flavor is load-bearing.
    #[tokio::test]
    async fn concurrent_stats_savers_keep_the_latest_map_on_disk() {
        let (engine, base) = test_engine();
        std::fs::create_dir_all(base.join("skills")).unwrap();
        let engine = std::sync::Arc::new(engine);
        let stats_path = base.join("skills").join(SKILL_STATS_FILE);

        let updater = |tag: &'static str| {
            let engine = std::sync::Arc::clone(&engine);
            let stats_path = stats_path.clone();
            let raw_name = format!("{tag}-raw");
            tokio::spawn(async move {
                for round in 0..12u32 {
                    // Real mutation path: bumps the counters, then saves.
                    engine.record_skill_outcome(tag, round % 2 == 0).await;
                    // Raw map mutation through the same guard the real paths
                    // take, followed by a direct save — this keeps a save in
                    // flight while the sibling task mutates the map.
                    {
                        let mut stats = engine.skill_stats.lock().await;
                        let entry = stats
                            .entry(raw_name.clone())
                            .or_insert_with(|| SkillStats::new(&raw_name));
                        entry.times_loaded += round + 1;
                    }
                    engine.save_stats().await.unwrap();
                    // No torn write: this synchronous read happens before any
                    // yield, and on the current-thread runtime no sibling can
                    // be polled into `save_stats` in that window — so no
                    // sibling's blocking write can be mid-truncate while we
                    // read. (See the doc comment above for the exact boundary
                    // of this guarantee.)
                    let on_disk = std::fs::read_to_string(&stats_path).unwrap();
                    let _: std::collections::HashMap<String, SkillStats> =
                        serde_json::from_str(&on_disk)
                            .expect("stats file must parse after every completed save");
                    tokio::task::yield_now().await;
                }
            })
        };
        let (a, b) = tokio::join!(updater("alpha"), updater("beta"));
        a.unwrap();
        b.unwrap();

        // Latest map wins: the disk bytes equal the serialization of the map
        // exactly as the engine holds it right now.
        let expected = {
            let stats = engine.skill_stats.lock().await;
            serde_json::to_string_pretty(&*stats).unwrap()
        };
        let on_disk = std::fs::read_to_string(&stats_path).unwrap();
        assert_eq!(on_disk, expected, "the newest snapshot must win on disk");
        let _ = std::fs::remove_dir_all(base);
    }
}

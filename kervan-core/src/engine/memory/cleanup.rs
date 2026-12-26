//! Memory cleanup scheduler for periodic maintenance.
//!
//! This module implements a background task that runs memory maintenance
//! at configurable intervals (default: every 24 hours). The cleanup:
//! 1. Applies decay to all memories based on time since last recall
//! 2. Archives memories below the importance threshold
//! 3. Cleans up the archive when it exceeds max_entries
//! 4. On its own daily cadence, runs deterministic consolidation
//!    (`consolidation.rs`) over every live store plus optional idle-time
//!    proposals (`proposals.rs`)
//!
//! The scheduler runs asynchronously without blocking the main flow.

use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

use super::consolidation::{consolidate_stores, ConsolidationSummary};
use super::proposals::{generate_proposals, IdleGate, ProposalGenerationSummary};
use crate::engine::evolution::distill::ExperienceModel;
use crate::engine::memory::{DecayConfig, MemoryArchive, MemoryStore, MemoryStoreRegistry};

// DEFAULT_CLEANUP_INTERVAL_HOURS is now configured via DecayConfig.cleanup_interval_hours

/// How often the scheduler wakes to check whether cleanup is due. Deliberately
/// shorter than the cleanup interval itself, for precise timing and quick
/// shutdown response.
const CLEANUP_CHECK_INTERVAL_SECS: u64 = 300;

/// Result of a cleanup run.
#[derive(Debug, Clone)]
pub struct CleanupResult {
    /// Number of memories archived.
    pub archived_count: usize,
    /// Number of memories permanently deleted from archive.
    pub deleted_count: usize,
    /// Timestamp of the cleanup run.
    pub timestamp: String,
    /// Duration of the cleanup run in milliseconds.
    pub duration_ms: u64,
}

/// State for tracking cleanup runs.
#[derive(Debug, Clone, Default)]
pub struct CleanupState {
    /// Last cleanup timestamp (ISO8601).
    pub last_run: Option<String>,
    /// Last deterministic consolidation timestamp (ISO8601), tracked
    /// separately so the two cadences are independent (#1365).
    pub last_consolidation_run: Option<String>,
    /// Number of cleanup runs since startup.
    pub run_count: u32,
    /// Total memories archived across all runs.
    pub total_archived: usize,
    /// Total memories deleted across all runs.
    pub total_deleted: usize,
}

/// Idle-time proposal generation configuration (#1369). Shares the
/// consolidation cadence with `consolidation.rs` and gates every model call
/// on the live session idle state.
pub struct ProposalRunner {
    model: Arc<dyn ExperienceModel>,
    cheap_model: String,
    timeout_secs: u64,
    idle: Arc<dyn IdleGate>,
}

impl ProposalRunner {
    pub fn new(
        model: Arc<dyn ExperienceModel>,
        cheap_model: String,
        timeout_secs: u64,
        idle: Arc<dyn IdleGate>,
    ) -> Self {
        Self {
            model,
            cheap_model,
            timeout_secs,
            idle,
        }
    }

    async fn generate(&self, stores: &[Arc<MemoryStore>]) -> ProposalGenerationSummary {
        generate_proposals(
            stores,
            self.model.as_ref(),
            &self.cheap_model,
            self.timeout_secs,
            self.idle.as_ref(),
        )
        .await
    }
}

/// Memory cleanup scheduler.
///
/// Runs periodic maintenance on the memory store to decay old memories
/// and archive low-importance ones. Runs in a background tokio task.
pub struct MemoryCleanupScheduler {
    /// Memory store to maintain when no registry is attached.
    memory_store: Arc<MemoryStore>,
    /// Per-project stores to maintain. Set in the daemon so every session's
    /// memory decays, not just the global store (#571).
    stores: Option<Arc<MemoryStoreRegistry>>,
    /// Memory archive for archived memories.
    archive: Arc<MemoryArchive>,
    /// Decay configuration.
    config: std::sync::RwLock<DecayConfig>,
    /// Cleanup interval in seconds.
    interval_secs: u64,
    /// Cleanup state tracking.
    state: Mutex<CleanupState>,
    /// Flag to signal shutdown.
    shutdown: Mutex<bool>,
    /// Optional idle-time proposal stage (#1369).
    proposal_runner: Option<Arc<ProposalRunner>>,
}

impl MemoryCleanupScheduler {
    /// Create a new cleanup scheduler.
    ///
    /// # Arguments
    /// * `memory_store` - The memory store to maintain
    /// * `archive` - The archive for low-importance memories
    /// * `config` - Decay configuration (cleanup_interval_hours is used)
    pub fn new(
        memory_store: Arc<MemoryStore>,
        archive: Arc<MemoryArchive>,
        config: DecayConfig,
    ) -> Self {
        let interval_secs = config.cleanup_interval_hours * 3600;
        Self {
            memory_store,
            stores: None,
            archive,
            config: std::sync::RwLock::new(config),
            interval_secs,
            state: Mutex::new(CleanupState::default()),
            shutdown: Mutex::new(false),
            proposal_runner: None,
        }
    }

    /// Create with custom interval (for testing).
    pub fn with_interval(
        memory_store: Arc<MemoryStore>,
        archive: Arc<MemoryArchive>,
        config: DecayConfig,
        interval_secs: u64,
    ) -> Self {
        Self {
            memory_store,
            stores: None,
            archive,
            config: std::sync::RwLock::new(config),
            interval_secs,
            state: Mutex::new(CleanupState::default()),
            shutdown: Mutex::new(false),
            proposal_runner: None,
        }
    }

    /// Maintain every live per-project store instead of the single store this
    /// scheduler was built with. The daemon attaches the shared registry so a
    /// session's project memory is decayed and archived like global memory.
    pub fn with_stores(mut self, stores: Arc<MemoryStoreRegistry>) -> Self {
        self.stores = Some(stores);
        self
    }

    /// Attach the idle-time proposal stage (#1369). Without a runner the
    /// consolidation cadence stays purely deterministic (zero model calls).
    pub fn with_proposal_runner(mut self, runner: Arc<ProposalRunner>) -> Self {
        self.proposal_runner = Some(runner);
        self
    }

    /// Update decay configuration dynamically on config reload (#517).
    pub fn update_config(&self, config: DecayConfig) {
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = config;
    }

    /// Read active decay configuration.
    pub fn decay_config(&self) -> DecayConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Run a single cleanup cycle.
    ///
    /// This is the main maintenance function that:
    /// 1. Applies decay to all memories
    /// 2. Archives low-importance memories
    /// 3. Cleans up archive if needed
    ///
    /// Returns the cleanup result.
    pub async fn run_cleanup(&self) -> CleanupResult {
        let start = std::time::Instant::now();
        let timestamp = chrono::Utc::now().to_rfc3339();

        crate::log_lifecycle!(info, "Memory cleanup: starting maintenance run...");

        // Run maintenance on every live store: the registry (when attached)
        // covers the global store plus each project, so per-session memory is
        // not left to accumulate forever.
        let (stores, per_store_config) = match &self.stores {
            Some(registry) => (registry.all_stores(), true),
            None => (vec![Arc::clone(&self.memory_store)], false),
        };
        let mut archived_count = 0;
        let mut deleted_count = 0;
        for store in stores {
            let config = if per_store_config {
                store.decay_config()
            } else {
                self.decay_config()
            };
            let result = store.run_maintenance(&self.archive, &config).await;
            archived_count += result.archived_ids.len();
            deleted_count += result.deleted_count;
        }

        // Second, independent cadence: deterministic consolidation (#1365).
        // Due-check mirrors `is_cleanup_due` and reads live config.
        if self.is_consolidation_due().await {
            let summary = self.run_consolidation().await;
            crate::log_lifecycle!(
                info,
                "Memory consolidation: {} processed, {} skipped, {} closed, {} repaired, {} clusters",
                summary.stores_processed,
                summary.stores_skipped,
                summary.entries_closed,
                summary.links_repaired,
                summary.clusters_found
            );
        }

        let duration_ms = start.elapsed().as_millis() as u64;

        crate::log_lifecycle!(
            info,
            "Memory cleanup: complete ({} archived, {} deleted, {}ms)",
            archived_count,
            deleted_count,
            duration_ms
        );

        // Update state
        {
            let mut state = self.state.lock().await;
            state.last_run = Some(timestamp.clone());
            state.run_count += 1;
            state.total_archived += archived_count;
            state.total_deleted += deleted_count;
        }

        CleanupResult {
            archived_count,
            deleted_count,
            timestamp,
            duration_ms,
        }
    }

    /// Get current cleanup state.
    pub async fn get_state(&self) -> CleanupState {
        self.state.lock().await.clone()
    }

    /// Check if a cleanup is due based on time since last run.
    pub async fn is_cleanup_due(&self) -> bool {
        let state = self.state.lock().await;
        match &state.last_run {
            None => true,
            Some(last) => {
                let last_time = chrono::DateTime::parse_from_rfc3339(last)
                    .map(|dt| dt.with_timezone(&chrono::Utc))
                    .unwrap_or_else(|_| chrono::Utc::now() - chrono::Duration::days(365));
                let elapsed = (chrono::Utc::now() - last_time).num_seconds() as u64;
                elapsed >= self.interval_secs
            }
        }
    }

    /// Whether the deterministic consolidation cadence is due. `0` disables
    /// both consolidation stages (default is 24h). Due-check mirrors
    /// `is_cleanup_due` and reads live config so a reload of
    /// `memory.consolidation_interval_hours` takes effect immediately.
    pub async fn is_consolidation_due(&self) -> bool {
        let interval_hours = self.decay_config().consolidation_interval_hours;
        if interval_hours == 0 {
            return false;
        }
        let interval_secs = interval_hours.saturating_mul(3600);
        let state = self.state.lock().await;
        match &state.last_consolidation_run {
            None => true,
            Some(last) => {
                let last_time = chrono::DateTime::parse_from_rfc3339(last)
                    .map(|dt| dt.with_timezone(&chrono::Utc))
                    .unwrap_or_else(|_| chrono::Utc::now() - chrono::Duration::days(365));
                let elapsed = (chrono::Utc::now() - last_time).num_seconds() as u64;
                elapsed >= interval_secs
            }
        }
    }

    /// Run one deterministic consolidation pass over every live store
    /// (registry-wide when attached, else the single store).
    pub async fn run_consolidation(&self) -> ConsolidationSummary {
        let stores = match &self.stores {
            Some(registry) => registry.all_stores(),
            None => vec![Arc::clone(&self.memory_store)],
        };
        let summary = consolidate_stores(&stores).await;
        // Stage 2 is gated on the live config so `/config reload` can turn
        // proposals off without restarting the daemon.
        if self.decay_config().proposals {
            if let Some(runner) = &self.proposal_runner {
                let proposals = runner.generate(&stores).await;
                if proposals.proposals > 0 {
                    crate::log_lifecycle!(
                        info,
                        "Memory proposals: {} generated, {} model calls, {} errors",
                        proposals.proposals,
                        proposals.model_calls,
                        proposals.errors
                    );
                }
            }
        }
        {
            let mut state = self.state.lock().await;
            state.last_consolidation_run = Some(chrono::Utc::now().to_rfc3339());
        }
        summary
    }

    /// Signal the scheduler to stop.
    pub async fn shutdown(&self) {
        let mut shutdown = self.shutdown.lock().await;
        *shutdown = true;
    }

    /// Check if shutdown was requested.
    async fn is_shutdown(&self) -> bool {
        *self.shutdown.lock().await
    }

    /// Start the scheduler loop.
    ///
    /// Runs forever (or until shutdown), checking periodically if a cleanup
    /// is needed. Does not block the caller - spawns a background task.
    ///
    /// # Returns
    /// A handle to the background task. The task will run until shutdown.
    pub fn start(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            crate::log_lifecycle!(
                info,
                "Memory cleanup scheduler started (interval: {}h)",
                self.interval_secs / 3600
            );

            loop {
                // Check for shutdown
                if self.is_shutdown().await {
                    crate::log_lifecycle!(info, "Memory cleanup scheduler: shutting down");
                    break;
                }

                // Check if cleanup is due
                if self.is_cleanup_due().await {
                    let result = self.run_cleanup().await;
                    crate::log_lifecycle!(
                        info,
                        "Memory cleanup: archived {}, deleted {}, took {}ms",
                        result.archived_count,
                        result.deleted_count,
                        result.duration_ms
                    );
                }

                // Sleep for a check interval
                tokio::time::sleep(Duration::from_secs(CLEANUP_CHECK_INTERVAL_SECS)).await;
            }

            crate::log_lifecycle!(info, "Memory cleanup scheduler stopped");
        })
    }

    /// Run cleanup immediately (for manual trigger).
    ///
    /// This bypasses the interval check and runs maintenance now.
    pub async fn run_now(&self) -> CleanupResult {
        self.run_cleanup().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_config() -> DecayConfig {
        DecayConfig {
            decay_rate: 0.99,
            recall_boost: 0.1,
            confirm_boost: 0.2,
            reject_penalty: 0.3,
            archive_threshold: 0.1,
            max_entries: 1000,
            cleanup_interval_hours: 24,
            prompt_char_budget: 6000,
            decision_extraction: Default::default(),
            temporal_enabled: true,
            write_policy: Default::default(),
            prompt_recall_boost: true,
            relevant_prefetch: true,
            endpoint_repeat: true,
            experience_distillation: true,
            consolidation_interval_hours: 0,
            proposals: true,
        }
    }

    /// Throwaway store + archive in a temp dir (the TempDir must stay bound
    /// for the test's lifetime, hence the tuple).
    fn fresh_memory_fixtures() -> (tempfile::TempDir, Arc<MemoryStore>, Arc<MemoryArchive>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemoryStore::load_with_path(dir.path().join("memory.jsonl")));
        let archive = Arc::new(MemoryArchive::load_with_path(
            dir.path().join("archive.jsonl"),
        ));
        (dir, store, archive)
    }

    #[tokio::test]
    async fn test_scheduler_creation() {
        let (_dir, store, archive) = fresh_memory_fixtures();
        let config = create_test_config();

        let scheduler =
            MemoryCleanupScheduler::new(Arc::clone(&store), Arc::clone(&archive), config);

        // Should be due for first run
        assert!(scheduler.is_cleanup_due().await);
    }

    #[tokio::test]
    async fn test_run_cleanup() {
        let (_dir, store, archive) = fresh_memory_fixtures();
        let config = create_test_config();

        // Clear for test

        let scheduler =
            MemoryCleanupScheduler::new(Arc::clone(&store), Arc::clone(&archive), config);

        let result = scheduler.run_cleanup().await;

        // Should complete without error
        assert_eq!(result.archived_count, 0); // Empty store
        assert_eq!(result.deleted_count, 0);
        assert!(!result.timestamp.is_empty());
    }

    #[tokio::test]
    async fn test_state_tracking() {
        let (_dir, store, archive) = fresh_memory_fixtures();
        let config = create_test_config();

        let scheduler =
            MemoryCleanupScheduler::new(Arc::clone(&store), Arc::clone(&archive), config);

        // Initial state
        let state = scheduler.get_state().await;
        assert_eq!(state.run_count, 0);
        assert!(state.last_run.is_none());

        // After one run
        scheduler.run_cleanup().await;
        let state = scheduler.get_state().await;
        assert_eq!(state.run_count, 1);
        assert!(state.last_run.is_some());

        // After second run
        scheduler.run_cleanup().await;
        let state = scheduler.get_state().await;
        assert_eq!(state.run_count, 2);
    }

    #[tokio::test]
    async fn test_not_due_after_run() {
        let (_dir, store, archive) = fresh_memory_fixtures();
        let config = create_test_config();

        let scheduler =
            MemoryCleanupScheduler::new(Arc::clone(&store), Arc::clone(&archive), config);

        // Initially due
        assert!(scheduler.is_cleanup_due().await);

        // After run, not due anymore (within interval)
        scheduler.run_cleanup().await;
        assert!(!scheduler.is_cleanup_due().await);
    }

    #[tokio::test]
    async fn test_shutdown() {
        let (_dir, store, archive) = fresh_memory_fixtures();
        let config = create_test_config();

        let scheduler = Arc::new(MemoryCleanupScheduler::new(
            Arc::clone(&store),
            Arc::clone(&archive),
            config,
        ));

        // Request shutdown
        scheduler.shutdown().await;

        // Should be flagged
        assert!(scheduler.is_shutdown().await);
    }

    #[tokio::test]
    async fn test_custom_interval() {
        let (_dir, store, archive) = fresh_memory_fixtures();
        let config = create_test_config();

        // Use very short interval for testing
        let scheduler = MemoryCleanupScheduler::with_interval(
            Arc::clone(&store),
            Arc::clone(&archive),
            config,
            1, // 1 second
        );

        // Should be due immediately
        assert!(scheduler.is_cleanup_due().await);

        // Run cleanup
        scheduler.run_cleanup().await;

        // Still due because interval is very short
        // (but the timestamp check has 1-second resolution)
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(scheduler.is_cleanup_due().await);
    }
}

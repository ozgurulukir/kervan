//! Cron scheduler — runs periodic tasks inside the daemon.
//!
//! Jobs are stored in `<KERVAN_HOME>/cron.json` and persist across daemon restarts.
//! Each job runs in a fresh query session and results are broadcast to all
//! connected clients (CLI, Telegram, WhatsApp).

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Mutex};
use tracing::{error, info, warn};

const CRON_FILE: &str = "cron.json";
/// How often the scheduler wakes up to check whether jobs are due.
/// Hard cap on stored jobs (#461 finding 5): a scripted loop or client
/// cannot inflate cron.json and fan out unbounded sessions every tick.
pub const MAX_CRON_JOBS: usize = 100;
/// Hard cap on concurrently running cron sessions (#461 finding 5): each
/// due job spawns a fresh engine per tick, so the in-flight guard needs a
/// global ceiling in addition to the per-job one.
const MAX_CONCURRENT_CRON_RUNS: usize = 8;
pub use super::cron_schedule::SCHEDULE_TIMEZONE_NOTE;
use super::cron_schedule::{parse_schedule, window_is_due, Schedule, CRON_TICK_INTERVAL_SECS};

// ── Data structures ──

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CronJob {
    pub id: String,
    pub name: String,
    pub prompt: String,
    /// Cron expression: "every 1h", "every 30m", "daily 09:00", "weekly mon 09:00"
    pub schedule: String,
    /// Which project cwd to run in (None = global)
    pub cwd: Option<String>,
    pub enabled: bool,
    pub created_at: String,
    pub last_run: Option<String>,
    pub last_result: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CronResult {
    pub job_id: String,
    pub job_name: String,
    pub text: String,
    pub timestamp: String,
}

/// Seconds elapsed since a job's persisted `last_run`, clamped at zero.
/// `None` means no usable timestamp; the caller then seeds "never fired".
fn elapsed_since_last_run(
    last_run: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<u64> {
    let ts = last_run?;
    let parsed = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    let elapsed = now
        .signed_duration_since(parsed.with_timezone(&chrono::Utc))
        .to_std()
        .unwrap_or_default();
    Some(elapsed.as_secs())
}

/// Whether an interval job is due. An unseen job (`None`) waits one full
/// interval instead of firing on the first tick after a restart.
fn interval_is_due(last_check: Option<Instant>, now: Instant, interval: Duration) -> bool {
    let last = last_check.unwrap_or(now);
    now.saturating_duration_since(last) >= interval
}

/// Claim the single run slot for a job. `false` means a previous run is still
/// in flight, so this tick must be skipped rather than stacking sessions.
fn claim_run_slot(in_flight: &mut HashSet<String>, job_id: &str) -> bool {
    in_flight.insert(job_id.to_string())
}

// ── Cron Manager ──

pub struct CronManager {
    jobs: Mutex<Vec<CronJob>>,
    /// Serializes snapshot→persist sequences: every mutating method holds this
    /// from before it snapshots state until its `save_jobs` completes, so two
    /// concurrent mutators cannot persist interleaved snapshots (last-writer-
    /// wins would silently drop a job from disk). This is a sequencing token,
    /// not a state lock — the state mutex `jobs` is never held across I/O.
    persist_lock: Mutex<()>,
    config_path: PathBuf,
    /// Broadcast channel for cron results → all clients
    result_tx: broadcast::Sender<CronResult>,
}

impl Default for CronManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CronManager {
    pub fn new() -> Self {
        // Shared state-root resolution (KERVAN_HOME, else ~/.kervan): a scoped
        // environment must not leak cron state into the real home, and no root
        // at all leaves the empty sentinel — reads nothing, writes fail (#669).
        let config_path = crate::brand::state_path(CRON_FILE);
        let manager = Self::new_with_path(config_path);
        info!("Cron: loaded jobs from {}", manager.config_path.display());
        manager
    }

    /// Construct a `CronManager` with a custom configuration path (for hermetic testing).
    pub fn new_with_path(config_path: PathBuf) -> Self {
        let jobs = Self::load_jobs(&config_path);
        let (result_tx, _) = broadcast::channel(64);
        Self {
            jobs: Mutex::new(jobs),
            persist_lock: Mutex::new(()),
            config_path,
            result_tx,
        }
    }

    /// Subscribe to cron results (for clients to receive notifications).
    pub fn subscribe(&self) -> broadcast::Receiver<CronResult> {
        self.result_tx.subscribe()
    }

    /// Add a new cron job.
    pub async fn add_job(
        &self,
        name: String,
        prompt: String,
        schedule: String,
        cwd: Option<String>,
    ) -> Result<CronJob, String> {
        // Validate schedule
        parse_schedule(&schedule).map_err(|e| {
            format!(
                "Invalid schedule '{}' ({}): {}",
                schedule, SCHEDULE_TIMEZONE_NOTE, e
            )
        })?;

        // Validate the working directory at add time (#461 finding 4): a
        // job pinned to a nonexistent directory would silently skip every
        // tick; canonicalize now so the job record carries a real path.
        if let Some(dir) = cwd.as_deref() {
            let mut resolved = None;
            if let Ok(path) = tokio::fs::canonicalize(dir).await {
                if tokio::fs::metadata(&path)
                    .await
                    .map(|m| m.is_dir())
                    .unwrap_or(false)
                {
                    resolved = Some(path);
                }
            }
            if resolved.is_none() {
                return Err(format!(
                    "Invalid cwd '{}': directory does not exist or is unreadable.",
                    dir
                ));
            }
        };

        // Job-count cap (#461 finding 5).
        if self.jobs.lock().await.len() >= MAX_CRON_JOBS {
            return Err(format!(
                "Cannot add job '{}': the job cap ({}) is reached. Remove unused jobs first.",
                name, MAX_CRON_JOBS
            ));
        }

        let job = CronJob {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            name,
            prompt,
            schedule,
            cwd,
            enabled: true,
            created_at: chrono::Utc::now().to_rfc3339(),
            last_run: None,
            last_result: None,
        };

        // Persist the new list OUTSIDE the state lock: the mutex must never
        // be held across blocking file I/O. The persist lock serializes
        // snapshot→persist so concurrent mutators cannot interleave. On a
        // persist failure nothing is mutated in memory, so callers see the
        // old state.
        let _persist = self.persist_lock.lock().await;
        let mut persisted_jobs = self.jobs.lock().await.clone();
        persisted_jobs.push(job.clone());
        self.save_jobs(&persisted_jobs).await?;
        self.jobs.lock().await.push(job.clone());
        Ok(job)
    }

    /// Remove a job by ID.
    pub async fn remove_job(&self, id: &str) -> bool {
        // Mutate under a short lock scope, persist the snapshot outside it
        // (no blocking I/O under the mutex); the persist lock serializes the
        // snapshot→persist sequence against the other mutators.
        let _persist = self.persist_lock.lock().await;
        let (removed, snapshot) = {
            let mut jobs = self.jobs.lock().await;
            let before = jobs.len();
            jobs.retain(|j| j.id != id);
            let removed = jobs.len() < before;
            (removed, jobs.clone())
        };
        if removed {
            if let Err(error) = self.save_jobs(&snapshot).await {
                error!("Cron: failed to persist removed job: {error}");
            }
        }
        removed
    }

    /// Enable/disable a job.
    pub async fn toggle_job(&self, id: &str) -> Option<bool> {
        let _persist = self.persist_lock.lock().await;
        let (result, snapshot) = {
            let mut jobs = self.jobs.lock().await;
            let mut result = None;
            for job in jobs.iter_mut() {
                if job.id == id {
                    job.enabled = !job.enabled;
                    result = Some(job.enabled);
                    break;
                }
            }
            (result, jobs.clone())
        };
        if result.is_some() {
            if let Err(error) = self.save_jobs(&snapshot).await {
                error!("Cron: failed to persist toggled job: {error}");
            }
        }
        result
    }

    /// List all jobs.
    pub async fn list_jobs(&self) -> Vec<CronJob> {
        self.jobs.lock().await.clone()
    }

    /// Update last_run and last_result for a job.
    async fn update_job_result(&self, id: &str, result: &str) {
        let _persist = self.persist_lock.lock().await;
        let (updated, snapshot) = {
            let mut jobs = self.jobs.lock().await;
            let mut updated = false;
            for job in jobs.iter_mut() {
                if job.id == id {
                    job.last_run = Some(chrono::Utc::now().to_rfc3339());
                    job.last_result = Some(result.chars().take(500).collect());
                    updated = true;
                    break;
                }
            }
            (updated, jobs.clone())
        };
        if updated {
            if let Err(error) = self.save_jobs(&snapshot).await {
                error!("Cron: failed to persist job result: {error}");
            }
        }
    }

    fn load_jobs(path: &PathBuf) -> Vec<CronJob> {
        match std::fs::read_to_string(path) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_else(|error| {
                warn!(
                    "Cron: cannot load {} because the state is malformed: {}. No jobs loaded.",
                    path.display(),
                    error
                );
                Vec::new()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                warn!(
                    "Cron: cannot load {} because the state file could not be read: {}. No jobs loaded.",
                    path.display(),
                    error
                );
                Vec::new()
            }
        }
    }

    /// Persist the job snapshot. The disk I/O runs in `spawn_blocking` so no
    /// async worker ever executes it inline (§3D); callers hold the persist
    /// lock across the `.await`, which is the lock's documented sequencing
    /// role — serializing snapshot→persist against the other mutators.
    async fn save_jobs(&self, jobs: &[CronJob]) -> Result<(), String> {
        let json = serde_json::to_string_pretty(jobs).map_err(|error| {
            format!("Cannot save cron jobs because serialization failed: {error}")
        })?;
        let path = self.config_path.clone();
        atomic_write_json_async(path, json).await.map_err(|error| {
            format!("Cannot save cron jobs because the state file could not be written: {error}")
        })
    }

    /// Re-persist the current job set under the sequencing lock so a shutdown
    /// racing a mutation cannot leave a stale snapshot on disk (#573 finding 4).
    pub async fn flush(&self) {
        let _persist = self.persist_lock.lock().await;
        let jobs = self.jobs.lock().await.clone();
        if let Err(error) = self.save_jobs(&jobs).await {
            error!("[cron] flush failed: {error}");
        }
    }

    /// Start the cron scheduler loop. Runs forever, checking jobs every 30 seconds.
    /// When a job fires, it calls the provided `run_fn` to execute the prompt
    /// and broadcasts the result to all subscribers.
    pub async fn start_scheduler(
        self: Arc<Self>,
        run_fn: Arc<
            dyn Fn(String, Option<String>) -> tokio::task::JoinHandle<String> + Send + Sync,
        >,
    ) {
        info!("Cron: scheduler started");
        let mut last_check: std::collections::HashMap<String, Instant> =
            std::collections::HashMap::new();
        let in_flight: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));

        // Seed interval jobs from their persisted last_run so a restart does
        // not fire every interval job on the first tick. Jobs that never ran
        // are seeded to "now" and wait one full interval (issue #461 #1).
        let boot_now = chrono::Utc::now();
        let boot_instant = Instant::now();
        for job in self.jobs.lock().await.iter() {
            if !job.enabled || !matches!(parse_schedule(&job.schedule), Ok(Schedule::Interval(_))) {
                continue;
            }
            let elapsed = elapsed_since_last_run(job.last_run.as_deref(), boot_now)
                .map(Duration::from_secs)
                .unwrap_or_default();
            let seeded = boot_instant
                .checked_sub(elapsed)
                .unwrap_or_else(Instant::now);
            last_check.insert(job.id.clone(), seeded);
        }

        loop {
            tokio::time::sleep(Duration::from_secs(CRON_TICK_INTERVAL_SECS)).await;

            let jobs = self.jobs.lock().await.clone();
            let now = chrono::Utc::now();

            for job in &jobs {
                if !job.enabled {
                    continue;
                }
                // A run that outlives its interval must not stack sessions.
                if in_flight.lock().await.contains(&job.id) {
                    continue;
                }

                let schedule = match parse_schedule(&job.schedule) {
                    Ok(s) => s,
                    Err(_) => continue,
                };

                let should_run = match &schedule {
                    Schedule::Interval(secs) => interval_is_due(
                        last_check.get(&job.id).copied(),
                        Instant::now(),
                        Duration::from_secs(*secs),
                    ),
                    // Daily/weekly use catch-up against the persisted
                    // last_run (#461 finding 2): the window fires even when
                    // the exact minute was skipped, and the 120s dedupe
                    // window is replaced by the last_run bound.
                    Schedule::Daily { .. } | Schedule::Weekly { .. } => {
                        window_is_due(job.last_run.as_deref(), &schedule, now)
                    }
                };

                // Global fan-out ceiling (#461 finding 5): even with the
                // per-job in-flight guard, many due jobs in one tick would
                // spawn unbounded sessions; refuse beyond the cap.
                if should_run && in_flight.lock().await.len() >= MAX_CONCURRENT_CRON_RUNS {
                    warn!(
                        "Cron: skipping job '{}' this tick - concurrent run cap ({}) reached",
                        job.name, MAX_CONCURRENT_CRON_RUNS
                    );
                    continue;
                }

                // A job without a working directory (created over the RPC
                // surface, which carries no cwd) refuses to run instead of
                // defaulting to the home directory (#461 finding 4); a job
                // whose directory vanished is skipped with a recorded
                // error rather than silently falling back.
                if should_run {
                    match job.cwd.as_deref() {
                        None => {
                            last_check.insert(job.id.clone(), Instant::now());
                            let error = format!("Job '{}' has no working directory; schedule it with an explicit cwd.", job.name);
                            error!("Cron: {}", error);
                            self.update_job_result(&job.id, &error).await;
                            continue;
                        }
                        Some(dir) => {
                            let mut valid = false;
                            if let Ok(path) = tokio::fs::canonicalize(dir).await {
                                valid = tokio::fs::metadata(&path)
                                    .await
                                    .map(|m| m.is_dir())
                                    .unwrap_or(false);
                            }
                            if !valid {
                                last_check.insert(job.id.clone(), Instant::now());
                                let error = format!(
                                    "Job '{}' working directory is missing or unreadable: {}",
                                    job.name, dir
                                );
                                error!("Cron: {}", error);
                                self.update_job_result(&job.id, &error).await;
                                continue;
                            }
                        }
                    }
                }

                if should_run {
                    {
                        let mut slots = in_flight.lock().await;
                        if !claim_run_slot(&mut slots, &job.id) {
                            continue;
                        }
                    }
                    last_check.insert(job.id.clone(), Instant::now());
                    info!("Cron: firing job '{}' ({})", job.name, job.id);

                    let job_clone = job.clone();
                    let self_clone = Arc::clone(&self);
                    let run_fn_clone = Arc::clone(&run_fn);
                    let in_flight_clone = Arc::clone(&in_flight);

                    tokio::spawn(async move {
                        let handle = run_fn_clone(job_clone.prompt.clone(), job_clone.cwd.clone());
                        let result_text = handle
                            .await
                            .unwrap_or_else(|e| format!("Cron job error: {}", e));
                        // Release the slot as soon as the run ends so the next
                        // due tick can fire even if persistence is slow.
                        in_flight_clone.lock().await.remove(&job_clone.id);

                        // Update job stats
                        self_clone
                            .update_job_result(&job_clone.id, &result_text)
                            .await;

                        // Broadcast result to all clients
                        let cron_result = CronResult {
                            job_id: job_clone.id.clone(),
                            job_name: job_clone.name.clone(),
                            text: result_text,
                            timestamp: chrono::Utc::now().to_rfc3339(),
                        };
                        let _ = self_clone.result_tx.send(cron_result);
                    });
                }
            }
        }
    }
}

/// Off-runtime wrapper so the async persist paths never execute the blocking
/// write inline (§3D). The synchronous core stays a plain fn for the in-file
/// unit tests.
async fn atomic_write_json_async(path: PathBuf, content: String) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || atomic_write_json(&path, &content))
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)))
}

fn atomic_write_json(path: &Path, content: &str) -> std::io::Result<()> {
    let temp_path = path.with_extension("json.tmp");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&temp_path)?;
        // fsync before the rename so a crash cannot leave an empty or
        // truncated state file behind (#461 finding 3).
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    {
        // Owner-only, matching the config writer in the same crate.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temp_path, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(temp_path, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_interval_minutes() {
        match parse_schedule("every 30m").unwrap() {
            Schedule::Interval(s) => assert_eq!(s, 1800),
            _ => panic!("Expected Interval"),
        }
    }

    #[test]
    fn test_parse_interval_hours() {
        match parse_schedule("every 2h").unwrap() {
            Schedule::Interval(s) => assert_eq!(s, 7200),
            _ => panic!("Expected Interval"),
        }
    }

    #[test]
    fn test_parse_interval_mixed() {
        match parse_schedule("every 1h30m").unwrap() {
            Schedule::Interval(s) => assert_eq!(s, 5400),
            _ => panic!("Expected Interval"),
        }
    }

    #[test]
    fn test_parse_daily() {
        match parse_schedule("daily 09:30").unwrap() {
            Schedule::Daily { hour, minute } => {
                assert_eq!(hour, 9);
                assert_eq!(minute, 30);
            }
            _ => panic!("Expected Daily"),
        }
    }

    #[test]
    fn test_parse_weekly() {
        match parse_schedule("weekly mon 08:00").unwrap() {
            Schedule::Weekly { day, hour, minute } => {
                assert_eq!(day, 0);
                assert_eq!(hour, 8);
                assert_eq!(minute, 0);
            }
            _ => panic!("Expected Weekly"),
        }
    }

    #[test]
    fn test_reject_too_short_interval() {
        assert!(parse_schedule("every 30s").is_err());
    }

    #[test]
    fn test_reject_invalid_format() {
        assert!(parse_schedule("at midnight").is_err());
    }

    #[test]
    fn test_reject_duration_overflow() {
        assert!(parse_schedule("every 18446744073709551615d").is_err());
    }

    #[test]
    fn test_atomic_cron_write_replaces_complete_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cron.json");
        atomic_write_json(&path, "[1]").unwrap();
        atomic_write_json(&path, "[2]").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "[2]");
    }

    #[tokio::test]
    async fn test_add_job_persist_failure_keeps_memory_unchanged() {
        // The config path's parent is a regular file, so create_dir_all (and
        // therefore every persist) fails: add_job must propagate the error
        // and leave the in-memory job list untouched.
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, b"").unwrap();
        let manager = CronManager::new_with_path(blocker.join("cron.json"));

        let result = manager
            .add_job("j".into(), "p".into(), "every 1h".into(), None)
            .await;
        assert!(result.is_err(), "persist failure must surface");
        assert!(manager.list_jobs().await.is_empty());
    }

    #[tokio::test]
    async fn test_remove_and_toggle_roundtrip_persists() {
        // Memory/disk round-trip guard: mutation + persist keep disk in sync.
        // (The no-lock-across-I/O property itself is enforced by review, not
        // mechanically here.)
        let dir = tempfile::tempdir().unwrap();
        let manager = CronManager::new_with_path(dir.path().join("cron.json"));
        let job = manager
            .add_job("j".into(), "p".into(), "every 1h".into(), None)
            .await
            .unwrap();
        assert!(manager.remove_job(&job.id).await);
        assert!(!manager.remove_job(&job.id).await);
        assert!(manager.list_jobs().await.is_empty());

        let job2 = manager
            .add_job("j2".into(), "p".into(), "every 1h".into(), None)
            .await
            .unwrap();
        assert_eq!(manager.toggle_job(&job2.id).await, Some(false));
        assert_eq!(manager.toggle_job(&job2.id).await, Some(true));
        // Disk reflects the re-enabled state.
        let on_disk = std::fs::read_to_string(dir.path().join("cron.json")).unwrap();
        assert!(on_disk.contains("\"enabled\": true"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_concurrent_adds_persist_every_job() {
        // Regression guard for the persist-serialization fix: concurrent
        // mutators must not drop each other's writes from disk (the old
        // snapshot-outside-lock pattern lost updates under last-writer-wins).
        // multi_thread flavor is required: on the default current-thread
        // runtime each add_job runs atomically between awaits, so the race
        // can never manifest and the guard would pass with the lock stripped.
        let dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(CronManager::new_with_path(dir.path().join("cron.json")));

        let mut handles = Vec::new();
        for i in 0..50 {
            let manager = Arc::clone(&manager);
            handles.push(tokio::spawn(async move {
                manager
                    .add_job(format!("job-{i}"), "p".into(), "every 1h".into(), None)
                    .await
                    .unwrap();
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }

        let memory = manager.list_jobs().await;
        assert_eq!(memory.len(), 50, "every concurrent add must land in memory");
        let on_disk = std::fs::read_to_string(dir.path().join("cron.json")).unwrap();
        let persisted: Vec<CronJob> = serde_json::from_str(&on_disk).unwrap();
        assert_eq!(
            persisted.len(),
            50,
            "every concurrent add must survive on disk"
        );
        let mut memory_ids: Vec<_> = memory.iter().map(|j| j.id.clone()).collect();
        let mut disk_ids: Vec<_> = persisted.iter().map(|j| j.id.clone()).collect();
        memory_ids.sort();
        disk_ids.sort();
        assert_eq!(memory_ids, disk_ids, "memory and disk must match exactly");
    }

    #[test]
    fn interval_due_respects_seeded_last_run() {
        let now = Instant::now();
        let interval = Duration::from_secs(60);
        assert!(
            !interval_is_due(None, now, interval),
            "an unseen job waits one full interval after start"
        );
        assert!(!interval_is_due(
            Some(now - Duration::from_secs(10)),
            now,
            interval
        ));
        assert!(interval_is_due(
            Some(now - Duration::from_secs(61)),
            now,
            interval
        ));
    }

    #[test]
    fn elapsed_since_last_run_parses_persisted_timestamp() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:02:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(
            elapsed_since_last_run(Some("2026-01-01T00:01:00Z"), now),
            Some(60)
        );
        assert_eq!(elapsed_since_last_run(None, now), None);
        assert_eq!(elapsed_since_last_run(Some("not-a-timestamp"), now), None);
        assert_eq!(
            elapsed_since_last_run(Some("2026-01-01T00:03:00Z"), now),
            Some(0),
            "future timestamps clamp to zero"
        );
    }

    #[test]
    fn claim_run_slot_prevents_overlapping_runs() {
        let mut slots = HashSet::new();
        assert!(claim_run_slot(&mut slots, "job-1"));
        assert!(!claim_run_slot(&mut slots, "job-1"), "overlap blocked");
        assert!(claim_run_slot(&mut slots, "job-2"), "other jobs unaffected");
        slots.remove("job-1");
        assert!(
            claim_run_slot(&mut slots, "job-1"),
            "slot released after the run ends"
        );
    }
}

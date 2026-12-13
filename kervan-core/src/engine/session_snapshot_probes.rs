//! Stateful-kit health counters for `DaemonSnapshot` (#1105).
//!
//! Split out of `session_snapshot.rs` so the snapshot sampler stays
//! under its file-length cap: this module owns only the `schedulers`
//! block types and the probe that fills them from the kit handles.
//! `session_snapshot` re-exports every name here.

use serde::Serialize;

/// Cron counters for the `schedulers` health block (#1105). Ages are
/// seconds since the most recent enabled job's `last_run`; `None` until
/// an enabled job has fired, so a web panel can render "never fired"
/// without a second call.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CronHealth {
    pub jobs: usize,
    pub enabled: usize,
    pub in_flight: usize,
    pub last_fire_age_secs: Option<u64>,
}

/// Wake lifetime counters for the `schedulers` health block (#1105).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct WakeHealth {
    pub fired_total: usize,
    pub skipped_total: usize,
}

/// Background-task counters for the `schedulers` health block (#1105).
/// `oldest_running_age_secs` is the age of the longest-running task;
/// `None` when nothing is running.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TaskHealth {
    pub running: usize,
    pub oldest_running_age_secs: Option<u64>,
}

/// Team counters for the `schedulers` health block (#1105): live handles
/// and agents currently in `running` state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TeamHealth {
    pub running: usize,
    pub running_agents: usize,
}

/// Stateful-kit counters sampled into both `health` and `sessionsList`
/// (#1105). Always serialized (zeros for an empty/unwired kit), so
/// consumers can read the block unconditionally.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SchedulersSnapshot {
    pub cron: CronHealth,
    pub wake: WakeHealth,
    pub tasks: TaskHealth,
    pub teams: TeamHealth,
}

/// Optional probe inputs for [`sample_with_probes`] (#1105): the kit
/// handles whose counters fill the `schedulers` block. `None` handles
/// report zeros — the shape the bin crate's legacy callers keep.
#[derive(Default)]
pub struct SchedulerProbes {
    pub cron: Option<std::sync::Arc<super::cron::CronManager>>,
    pub wake: Option<std::sync::Arc<super::wake::WakeManager>>,
    pub tasks: Option<std::sync::Arc<super::task_manager::TaskManager>>,
    pub teams: Option<std::sync::Arc<super::team::TeamManager>>,
}

impl SchedulerProbes {
    /// Probe every wired handle once. Each probe reads existing counters
    /// under at most two short locks taken in sequence: cron's two mutexes
    /// (`CronManager::health_counts`), the teams' two separate read passes
    /// (`TeamManager::running_health`, not one atomic snapshot), tasks' one
    /// read pass (`TaskManager::running_health`), and wake's lock-free
    /// atomics (`WakeManager::fired_skipped_totals`) — no lock is held
    /// across an await point beyond acquiring the read itself, and no new
    /// state is kept.
    pub async fn sample(&self) -> SchedulersSnapshot {
        let cron = match &self.cron {
            Some(manager) => {
                let (jobs, enabled, in_flight, last_fire_age_secs) = manager.health_counts().await;
                CronHealth {
                    jobs,
                    enabled,
                    in_flight,
                    last_fire_age_secs,
                }
            }
            None => CronHealth::default(),
        };
        let wake = match &self.wake {
            Some(manager) => {
                let (fired_total, skipped_total) = manager.fired_skipped_totals();
                WakeHealth {
                    fired_total,
                    skipped_total,
                }
            }
            None => WakeHealth::default(),
        };
        let tasks = match &self.tasks {
            Some(manager) => {
                let (running, oldest_running_age_secs) = manager.running_health().await;
                TaskHealth {
                    running,
                    oldest_running_age_secs,
                }
            }
            None => TaskHealth::default(),
        };
        let teams = match &self.teams {
            Some(manager) => {
                let (running, running_agents) = manager.running_health().await;
                TeamHealth {
                    running,
                    running_agents,
                }
            }
            None => TeamHealth::default(),
        };
        SchedulersSnapshot {
            cron,
            wake,
            tasks,
            teams,
        }
    }
}

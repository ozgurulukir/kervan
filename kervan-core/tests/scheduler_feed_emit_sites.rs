//! #1126: each scheduler emit site lands exactly one line in the global
//! feed, filtered by unique ids. One test only: the feed install is
//! first-install-wins per process, and this binary installs it once.
//! Sites: `task.skipped` choke + Pending-guard sweep
//! (`engine/team/executor.rs:1369,2686-2700`); background
//! `task.completed` runner + abort (`engine/task_manager.rs:354,515`);
//! `cron.run.end` + `(failed:)` classification (`engine/cron.rs:511-518`);
//! `wake.skipped` choke (`engine/wake.rs:860`). Time: real clock here;
//! cron drives on a separate paused runtime (see the cron section).

use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::cron::{CronJob, CronManager};
use kervan_core::engine::kit::HeadlessEngineKit;
use kervan_core::engine::task_manager::{BgTaskStatus, TaskManager};
use kervan_core::engine::team::executor::{TeamConfig, TeamExecutor};
use kervan_core::engine::team::types::{SubAgent, SubAgentStatus, TeamMode};
use kervan_core::engine::wake::{WakeEvent, WakeManager};
use kervan_core::mesh::events_feed::init_global_at;
use kervan_core::tools::trait_def::Tool;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Client pointed at a just-closed loopback port, zero retries: engines
/// fail hermetically in milliseconds, no real provider involved.
fn fast_fail_client() -> Arc<UnifiedClient> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("loopback addr").port();
    drop(listener);
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: Some(format!("http://127.0.0.1:{port}")),
        max_retries: Some(0),
        api_path: None,
    }))
}

fn test_kit(sessions_dir: &Path) -> HeadlessEngineKit {
    let mut kit = HeadlessEngineKit::for_test();
    kit.sessions_dir = Some(sessions_dir.to_path_buf());
    kit.max_retries_per_model = 0;
    kit
}

fn feed_lines(feed_path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(feed_path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn lines_where<'a>(
    lines: &'a [serde_json::Value],
    kind: &str,
    key: &str,
    value: &str,
) -> Vec<&'a serde_json::Value> {
    lines
        .iter()
        .filter(|line| line["kind"] == kind && line[key] == value)
        .collect()
}

/// The single matching line, asserting there is exactly one.
fn one_line<'a>(
    lines: &'a [serde_json::Value],
    kind: &str,
    key: &str,
    value: &str,
) -> &'a serde_json::Value {
    let hits = lines_where(lines, kind, key, value);
    assert_eq!(
        hits.len(),
        1,
        "exactly one {kind} line with {key}={value}: {hits:?}"
    );
    hits[0]
}

/// Poll until a matching line appears or the deadline passes.
async fn wait_for_line(feed_path: &Path, kind: &str, key: &str, value: &str, secs: u64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if !lines_where(&feed_lines(feed_path), kind, key, value).is_empty() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for a {kind} line with {key}={value}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn scheduler_emit_sites_fire_exactly_once() {
    let suffix = uuid::Uuid::new_v4().to_string();
    let feed_dir = tempfile::tempdir().expect("feed tempdir");
    let work_dir = tempfile::tempdir().expect("work tempdir");
    let feed_path = feed_dir.path().join("live.jsonl");
    init_global_at(feed_dir.path().to_path_buf());
    let cwd = work_dir.path().to_path_buf();
    let no_tools: Vec<Arc<dyn Tool>> = Vec::new();

    // (a) task.skipped: two failing roots, one shared dependent. The
    // Pending guard must keep the second root's sweep from re-emitting.
    let executor = TeamExecutor::new(
        fast_fail_client(),
        no_tools.clone(),
        cwd.clone(),
        "test-model".to_string(),
        test_kit(&work_dir.path().join("sessions")),
    );
    let mut team = executor
        .create_team(
            format!("dag-{suffix}"),
            TeamConfig {
                mode: TeamMode::Dag,
                ..Default::default()
            },
        )
        .await
        .expect("create team");
    let team_id = team.id.clone();
    let (root1, root2, dependent) = (
        format!("root1-{suffix}"),
        format!("root2-{suffix}"),
        format!("dependent-{suffix}"),
    );
    let agents = [
        SubAgent::new(root1.clone(), "root one"),
        SubAgent::new(root2.clone(), "root two"),
        SubAgent::new(dependent.clone(), "shared dependent")
            .with_dependency(root1.clone())
            .with_dependency(root2.clone()),
    ];
    for agent in agents {
        executor
            .add_agent(&mut team, agent)
            .await
            .expect("add agent");
    }
    let result = executor.execute(team).await;
    assert_eq!(
        result.team.get_agent(&dependent).expect("dependent").status,
        SubAgentStatus::Skipped
    );

    // (b) task.completed, abort path: stop lands while Running (the
    // spawned engine has not failed yet on this current-thread runtime).
    let tasks = TaskManager::new(
        fast_fail_client(),
        no_tools,
        test_kit(&work_dir.path().join("sessions-bg")),
    );
    let abort_tid = tasks
        .create_task(
            format!("abort-{suffix}"),
            "do something".into(),
            cwd.clone(),
            "test-model".into(),
        )
        .await;
    assert!(
        tasks.stop_task(&abort_tid).await,
        "stop must land while running"
    );

    // (b) task.completed, runner path: let the engine fail on its own.
    let runner_tid = tasks
        .create_task(
            format!("runner-{suffix}"),
            "do something".into(),
            cwd.clone(),
            "test-model".into(),
        )
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let runner_status = loop {
        let task = tasks
            .get_task_status(&runner_tid)
            .await
            .expect("runner task");
        if task.status != BgTaskStatus::Running {
            break task.status;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "runner task never terminated"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let runner_ok = matches!(runner_status, BgTaskStatus::Completed);
    wait_for_line(
        &feed_path,
        "task.completed",
        "correlation_id",
        &runner_tid,
        5,
    )
    .await;

    // (d) wake.skipped: publish before any runner is installed.
    let wake = Arc::new(WakeManager::new_with_path(
        work_dir.path().join("wake.json"),
    ));
    let sub_name = format!("wake-{suffix}");
    let wake_kind = format!("probe.{suffix}");
    wake.add_subscription(
        sub_name.clone(),
        "*".into(),
        "p".into(),
        None,
        Some(0),
        None,
        None,
    )
    .await
    .expect("add wake subscription");
    Arc::clone(&wake)
        .publish(WakeEvent {
            kind: wake_kind.clone(),
            source: "scheduler-feed-test".into(),
            summary: format!("wake-{suffix}"),
            payload: serde_json::json!({}),
        })
        .await;

    // (c) cron.run.end on a paused runtime in a blocking thread. The
    // job's last_run is two hours past, so boot seeding (std Instant)
    // makes it due on the first tick; advancing paused time 31s fires
    // that tick (the scheduler's tokio sleep) with no real 30s wait.
    let cron_job_id = format!("cron-{suffix}");
    let cron_name = format!("cronjob-{suffix}");
    let cron_dir = tempfile::tempdir().expect("cron tempdir");
    let cron_path = cron_dir.path().join("cron.json");
    let job = CronJob {
        id: cron_job_id.clone(),
        name: cron_name.clone(),
        prompt: "check".into(),
        schedule: "every 1m".into(),
        cwd: Some(cwd.to_string_lossy().to_string()),
        enabled: true,
        created_at: chrono::Utc::now().to_rfc3339(),
        last_run: Some((chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339()),
        last_result: None,
    };
    std::fs::write(
        &cron_path,
        serde_json::to_string_pretty(&[job]).expect("serialize"),
    )
    .expect("write cron.json");
    let (cron_feed_path, cron_id) = (feed_path.clone(), cron_job_id.clone());
    let cron_lines = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .expect("paused runtime");
        runtime.block_on(async move {
            let manager = Arc::new(CronManager::new_with_path(cron_path));
            let run_fn: Arc<
                dyn Fn(String, Option<String>) -> tokio::task::JoinHandle<String> + Send + Sync,
            > = Arc::new(|_, _| tokio::spawn(async move { "(failed: boom)".to_string() }));
            let scheduler = tokio::spawn(Arc::clone(&manager).start_scheduler(run_fn));
            for _ in 0..3 {
                tokio::task::yield_now().await; // let boot seeding run
            }
            tokio::time::advance(Duration::from_secs(31)).await;
            let mut found = Vec::new();
            for _ in 0..2000 {
                found = lines_where(
                    &feed_lines(&cron_feed_path),
                    "cron.run.end",
                    "correlation_id",
                    &cron_id,
                )
                .into_iter()
                .cloned()
                .collect();
                if !found.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            scheduler.abort();
            found
        })
    })
    .await
    .expect("cron paused-runtime thread");
    assert_eq!(
        cron_lines.len(),
        1,
        "one cron.run.end during the drive: {cron_lines:?}"
    );

    // Final assertions on a fresh read: a late double-emit (e.g. the
    // aborted task's runner finalizing after the abort emit) fails here.
    let lines = feed_lines(&feed_path);
    let skipped = one_line(&lines, "task.skipped", "agent", &dependent);
    assert_eq!(skipped["correlation_id"], team_id);
    assert_eq!(skipped["reason"], "Dependency failed");
    let suffix_skips: Vec<_> = lines
        .iter()
        .filter(|line| {
            line["kind"] == "task.skipped"
                && line["agent"].as_str().is_some_and(|a| a.contains(&suffix))
        })
        .collect();
    assert_eq!(
        suffix_skips.len(),
        1,
        "only the dependent emits task.skipped: {suffix_skips:?}"
    );

    let aborted = one_line(&lines, "task.completed", "correlation_id", &abort_tid);
    assert_eq!(aborted["agent"], abort_tid);
    assert_eq!(aborted["ok"], false);
    assert_eq!(aborted["reason"], "aborted");

    let ran = one_line(&lines, "task.completed", "correlation_id", &runner_tid);
    assert_eq!(ran["agent"], runner_tid);
    assert_eq!(ran["ok"], runner_ok, "ok must mirror the terminal status");

    let wake_skipped = one_line(&lines, "wake.skipped", "agent", &sub_name);
    assert_eq!(wake_skipped["event_kind"], wake_kind);
    assert!(
        wake_skipped["reason"]
            .as_str()
            .is_some_and(|r| r.contains("runner")),
        "expected the no-runner guard reason, got: {:?}",
        wake_skipped["reason"]
    );

    let cron_end = one_line(&lines, "cron.run.end", "correlation_id", &cron_job_id);
    assert_eq!(cron_end["agent"], cron_name);
    assert_eq!(
        cron_end["ok"], false,
        "in-band (failed: …) must classify ok=false"
    );
}

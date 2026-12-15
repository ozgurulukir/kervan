//! #1126 + #1137: each scheduler emit site lands exactly one line in the
//! global feed, filtered by unique ids. One test only: the feed install
//! is first-install-wins per process, and this binary installs it once.
//! Sites: `task.skipped` choke + Pending-guard sweep plus the non-DAG
//! callers — sequence-abort, parallel/sequence/DAG budget sweeps, DAG
//! abort (`engine/team/executor.rs:1369,1887,2090,2097,2395,2433,2440,2692`;
//! the :2635 unreachable sweep is shadowed in the budget
//! constructions below (classified keep, #1152: reachable via the
//! capability-error merge path that fails a node without
//! `skip_dependents` — pinned in the lib dispatch_pinning_tests);
//! in these constructions its silence is pinned by the exact
//! global skip count and the DAG-budget reason assertions below);
//! the finalize sweep at `:1762` — pinned by (a7) below, which presets
//! one agent Running so the DAG abort branch (Pending-only) leaves it
//! non-terminal for finalize to skip+emit; in the (a2)/(a5) abort teams
//! finalize runs aborted=true over already-skipped agents and emits
//! nothing there);
//! background `task.started` + `task.completed` runner + abort
//! (`engine/task_manager.rs:242,354,515`); `cron.run.start`,
//! `cron.run.skip` x3 (concurrency-cap, no-working-directory,
//! working-directory-missing), `cron.run.end` failed + success
//! classification (`engine/cron.rs:424,444,468,490,514`); `wake.skipped`
//! choke via publish `:575`, trigger `:586,:593`, fire_inline `:612,:619`
//! (`engine/wake.rs:860`). Time: real clock for the teams/tasks/wake
//! sections; cron drives on a separate paused runtime (see cron).

use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::cron::{CronJob, CronManager};
use kervan_core::engine::kit::HeadlessEngineKit;
use kervan_core::engine::task_manager::{BgTaskStatus, TaskManager};
use kervan_core::engine::team::executor::{TeamConfig, TeamExecutor};
use kervan_core::engine::team::types::{SubAgent, SubAgentStatus, TeamBudget, TeamMode};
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

/// Zero-token cap: `breach_reason(0)` trips immediately (`0 >= 0`), so
/// every budget sweep fires before any engine spawn. An explicit team
/// budget is never overridden by the executor default.
fn zero_budget() -> TeamBudget {
    TeamBudget {
        max_cost_usd: None,
        max_tokens: Some(0),
        max_time_secs: None,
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

    // (a2) Sequence abort (executor.rs:2090): the abort sender is
    // already true, so every iteration hits the sequence abort branch
    // and skips its agent before any spawn. By the time
    // finalize_team_result(aborted=true) runs, every agent is already
    // Skipped (terminal), so the finalize sweep (:1762) emits nothing
    // here — its own pin is the preset-Running construction in (a7).
    let (seq_abort_tx, _seq_abort_rx) = tokio::sync::watch::channel(true);
    let seq_executor = TeamExecutor::new(
        fast_fail_client(),
        no_tools.clone(),
        cwd.clone(),
        "test-model".to_string(),
        test_kit(&work_dir.path().join("sessions-seq-abort")),
    )
    .with_abort_sender(seq_abort_tx);
    let mut seq_team = seq_executor
        .create_team(
            format!("seq-abort-{suffix}"),
            TeamConfig {
                mode: TeamMode::Sequence,
                ..Default::default()
            },
        )
        .await
        .expect("create seq team");
    let seq_team_id = seq_team.id.clone();
    let seq_a = format!("seq-abort-a-{suffix}");
    let seq_b = format!("seq-abort-b-{suffix}");
    for agent in [
        SubAgent::new(seq_a.clone(), "seq abort a"),
        SubAgent::new(seq_b.clone(), "seq abort b"),
    ] {
        seq_executor
            .add_agent(&mut seq_team, agent)
            .await
            .expect("add seq agent");
    }
    let seq_result = seq_executor.execute(seq_team).await;
    for id in [&seq_a, &seq_b] {
        assert_eq!(
            seq_result.team.get_agent(id).expect("seq agent").status,
            SubAgentStatus::Skipped,
            "{id} must end skipped"
        );
    }

    // (a3) Parallel budget sweep (executor.rs:1887): zero-cap budget,
    // one agent, no spawn.
    let par_budget_executor = TeamExecutor::new(
        fast_fail_client(),
        no_tools.clone(),
        cwd.clone(),
        "test-model".to_string(),
        test_kit(&work_dir.path().join("sessions-par-budget")),
    );
    let mut par_budget_team = par_budget_executor
        .create_team(
            format!("par-budget-{suffix}"),
            TeamConfig {
                mode: TeamMode::Parallel,
                budget: Some(zero_budget()),
                ..Default::default()
            },
        )
        .await
        .expect("create parallel budget team");
    let par_budget_team_id = par_budget_team.id.clone();
    let par_budget_agent = format!("par-budget-{suffix}");
    par_budget_executor
        .add_agent(
            &mut par_budget_team,
            SubAgent::new(par_budget_agent.clone(), "parallel budget"),
        )
        .await
        .expect("add parallel budget agent");
    let par_budget_result = par_budget_executor.execute(par_budget_team).await;
    assert_eq!(
        par_budget_result
            .team
            .get_agent(&par_budget_agent)
            .expect("parallel budget agent")
            .status,
        SubAgentStatus::Skipped
    );

    // (a4) Sequence budget sweep (executor.rs:2097): zero-cap budget,
    // one agent, no spawn. (Abort is checked first; it stays false.)
    let seq_budget_executor = TeamExecutor::new(
        fast_fail_client(),
        no_tools.clone(),
        cwd.clone(),
        "test-model".to_string(),
        test_kit(&work_dir.path().join("sessions-seq-budget")),
    );
    let mut seq_budget_team = seq_budget_executor
        .create_team(
            format!("seq-budget-{suffix}"),
            TeamConfig {
                mode: TeamMode::Sequence,
                budget: Some(zero_budget()),
                ..Default::default()
            },
        )
        .await
        .expect("create sequence budget team");
    let seq_budget_team_id = seq_budget_team.id.clone();
    let seq_budget_agent = format!("seq-budget-{suffix}");
    seq_budget_executor
        .add_agent(
            &mut seq_budget_team,
            SubAgent::new(seq_budget_agent.clone(), "sequence budget"),
        )
        .await
        .expect("add sequence budget agent");
    let seq_budget_result = seq_budget_executor.execute(seq_budget_team).await;
    assert_eq!(
        seq_budget_result
            .team
            .get_agent(&seq_budget_agent)
            .expect("sequence budget agent")
            .status,
        SubAgentStatus::Skipped
    );

    // (a5) DAG abort sweep (executor.rs:2395): pre-aborted sender, one
    // Pending root. The abort branch fires before any spawn; the
    // agent is already Skipped when finalize sweeps.
    let (dag_abort_tx, _dag_abort_rx) = tokio::sync::watch::channel(true);
    let dag_abort_executor = TeamExecutor::new(
        fast_fail_client(),
        no_tools.clone(),
        cwd.clone(),
        "test-model".to_string(),
        test_kit(&work_dir.path().join("sessions-dag-abort")),
    )
    .with_abort_sender(dag_abort_tx);
    let mut dag_abort_team = dag_abort_executor
        .create_team(
            format!("dag-abort-{suffix}"),
            TeamConfig {
                mode: TeamMode::Dag,
                ..Default::default()
            },
        )
        .await
        .expect("create dag abort team");
    let dag_abort_team_id = dag_abort_team.id.clone();
    let dag_abort_agent = format!("dag-abort-{suffix}");
    dag_abort_executor
        .add_agent(
            &mut dag_abort_team,
            SubAgent::new(dag_abort_agent.clone(), "dag abort"),
        )
        .await
        .expect("add dag abort agent");
    let dag_abort_result = dag_abort_executor.execute(dag_abort_team).await;
    assert_eq!(
        dag_abort_result
            .team
            .get_agent(&dag_abort_agent)
            .expect("dag abort agent")
            .status,
        SubAgentStatus::Skipped
    );

    // (a6) DAG budget sweep: A <- B <- C with a zero-cap budget. A is
    // ready; the budget branch fails A's node and `skip_dependents`
    // (transitive BFS, scheduler.rs:823) marks B and C Skipped with
    // the budget reason, so the sweep emits all three
    // (executor.rs:2433,2440). The next loop finds nothing ready and
    // nothing in flight with every agent already terminal, so the
    // :2635 unreachable sweep emits nothing here — in this budget
    // construction it is shadowed (the budget fail path skips
    // downstream first); the sweep itself is classified keep
    // (#1152, reachable via the capability-error merge path) and
    // pinned in the lib dispatch_pinning_tests. Its silence here
    // is asserted below via the exact global skip count).
    let dag_budget_executor = TeamExecutor::new(
        fast_fail_client(),
        no_tools.clone(),
        cwd.clone(),
        "test-model".to_string(),
        test_kit(&work_dir.path().join("sessions-dag-budget")),
    );
    let mut dag_budget_team = dag_budget_executor
        .create_team(
            format!("dag-budget-{suffix}"),
            TeamConfig {
                mode: TeamMode::Dag,
                budget: Some(zero_budget()),
                ..Default::default()
            },
        )
        .await
        .expect("create dag budget team");
    let dag_budget_team_id = dag_budget_team.id.clone();
    let (dag_a, dag_b, dag_c) = (
        format!("dag-budget-a-{suffix}"),
        format!("dag-budget-b-{suffix}"),
        format!("dag-budget-c-{suffix}"),
    );
    for agent in [
        SubAgent::new(dag_a.clone(), "dag budget a"),
        SubAgent::new(dag_b.clone(), "dag budget b").with_dependency(dag_a.clone()),
        SubAgent::new(dag_c.clone(), "dag budget c").with_dependency(dag_b.clone()),
    ] {
        dag_budget_executor
            .add_agent(&mut dag_budget_team, agent)
            .await
            .expect("add dag budget agent");
    }
    let dag_budget_result = dag_budget_executor.execute(dag_budget_team).await;
    for id in [&dag_a, &dag_b, &dag_c] {
        assert_eq!(
            dag_budget_result
                .team
                .get_agent(id)
                .expect("dag budget agent")
                .status,
            SubAgentStatus::Skipped,
            "{id} must end skipped"
        );
    }

    // (a7) Finalize sweep (executor.rs:1762): a DAG team with one agent
    // preset to Running and a pre-aborted sender. The DAG abort branch
    // (:2392) skips only Pending agents, so the Running agent reaches
    // finalize non-terminal and finalize's sweep skips+emits it — the
    // only emit for this agent. (In (a2)/(a5) every agent is already
    // terminal at finalize, so :1762 emits nothing there.)
    let (fin_abort_tx, _fin_abort_rx) = tokio::sync::watch::channel(true);
    let fin_executor = TeamExecutor::new(
        fast_fail_client(),
        no_tools.clone(),
        cwd.clone(),
        "test-model".to_string(),
        test_kit(&work_dir.path().join("sessions-finalize")),
    )
    .with_abort_sender(fin_abort_tx);
    let mut fin_team = fin_executor
        .create_team(
            format!("finalize-{suffix}"),
            TeamConfig {
                mode: TeamMode::Dag,
                ..Default::default()
            },
        )
        .await
        .expect("create finalize team");
    let fin_team_id = fin_team.id.clone();
    let fin_agent = format!("finalize-{suffix}");
    let mut fin_sub = SubAgent::new(fin_agent.clone(), "finalize sweep");
    fin_sub.start();
    fin_executor
        .add_agent(&mut fin_team, fin_sub)
        .await
        .expect("add finalize agent");
    let fin_result = fin_executor.execute(fin_team).await;
    assert_eq!(
        fin_result
            .team
            .get_agent(&fin_agent)
            .expect("finalize agent")
            .status,
        SubAgentStatus::Skipped,
        "preset-Running agent must be skipped by the finalize sweep"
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

    // (d2) wake.skipped via trigger — unknown target resolves to Err,
    // which records the skip with the target string as the agent
    // (wake.rs:586). No runner is installed, so no other path fires.
    let ghost_target = format!("ghost-{suffix}");
    let trigger_kind = format!("trigger.{suffix}");
    let trigger_err = Arc::clone(&wake)
        .trigger(
            &ghost_target,
            WakeEvent {
                kind: trigger_kind.clone(),
                source: "scheduler-feed-test".into(),
                summary: "trigger ghost".into(),
                payload: serde_json::json!({}),
            },
        )
        .await;
    assert!(trigger_err.is_err(), "unknown trigger target must error");

    // (d3) wake.skipped via trigger — known subscription, try_fire
    // rejects (no runner), recorded under the subscription name
    // (wake.rs:593).
    let trigger_sub = format!("wake-trigger-{suffix}");
    wake.add_subscription(
        trigger_sub.clone(),
        "*".into(),
        "p".into(),
        None,
        Some(0),
        None,
        None,
    )
    .await
    .expect("add wake trigger subscription");
    let trigger2_err = Arc::clone(&wake)
        .trigger(
            &trigger_sub,
            WakeEvent {
                kind: trigger_kind.clone(),
                source: "scheduler-feed-test".into(),
                summary: "trigger known".into(),
                payload: serde_json::json!({}),
            },
        )
        .await;
    assert!(trigger2_err.is_err(), "no-runner trigger must error");

    // (d4) wake.skipped via fire_inline — no runner installed
    // (wake.rs:612). Agent name is `inline:{label}`.
    let inline_label = format!("inline-norunner-{suffix}");
    let inline_err = Arc::clone(&wake)
        .fire_inline(inline_label.clone(), "prompt".into(), None)
        .await;
    assert!(inline_err.is_err(), "no-runner fire_inline must error");

    // (d5) wake.skipped via fire_inline — runner installed but the
    // single concurrent slot is held by a pending wake session
    // (wake.rs:619). A dedicated manager caps concurrency at 1; the
    // first fire_inline parks its permit on a never-resolving handle,
    // the second is refused as busy.
    let busy_wake = Arc::new(WakeManager::with_options(
        work_dir.path().join("wake-busy.json"),
        1,
        4096,
        100,
        0,
    ));
    busy_wake.set_runner(Arc::new(|_, _| {
        tokio::spawn(async move { std::future::pending::<String>().await })
    }));
    let busy_label = format!("busy-{suffix}");
    Arc::clone(&busy_wake)
        .fire_inline(busy_label.clone(), "prompt".into(), None)
        .await
        .expect("first fire_inline takes the only slot");
    let busy_err = Arc::clone(&busy_wake)
        .fire_inline(busy_label.clone(), "prompt".into(), None)
        .await;
    assert!(busy_err.is_err(), "second fire_inline must hit the cap");

    // (c) cron on a paused runtime in a blocking thread. Every job's
    // last_run is two hours past, so boot seeding (std Instant) makes
    // them due on the first tick; advancing paused time 31s fires
    // that tick (the scheduler's tokio sleep) with no real 30s wait.
    // Jobs in file order: one failed run, one successful run, three
    // skip shapes (no cwd, missing cwd, concurrency-cap victim — the
    // cap victim is deliberately last so the eight runners ahead of
    // it fill the in-flight set first).
    let due_last_run = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
    let make_job = |suffix: &str, prompt: &str, cwd: Option<String>| CronJob {
        id: format!("cron-{suffix}"),
        name: format!("cronjob-{suffix}"),
        prompt: prompt.into(),
        schedule: "every 1m".into(),
        cwd,
        enabled: true,
        created_at: chrono::Utc::now().to_rfc3339(),
        last_run: Some(due_last_run.clone()),
        last_result: None,
    };
    let good_cwd = cwd.to_string_lossy().to_string();
    let missing_cwd = work_dir
        .path()
        .join("does-not-exist")
        .to_string_lossy()
        .to_string();
    // The failed job's prompt is the fail-marker the run_fn keys on.
    let mut jobs = vec![
        make_job(
            &format!("fail-{suffix}"),
            "fail-marker",
            Some(good_cwd.clone()),
        ),
        make_job(&format!("ok-{suffix}"), "check", Some(good_cwd.clone())),
        make_job(&format!("nocwd-{suffix}"), "check", None),
        make_job(&format!("missing-{suffix}"), "check", Some(missing_cwd)),
    ];
    // Eight slot-holding fills: their run handles never resolve, so
    // the in-flight set stays at the cap when the victim's turn comes.
    for i in 0..8 {
        jobs.push(make_job(
            &format!("fill{i}-{suffix}"),
            "fill-hold",
            Some(good_cwd.clone()),
        ));
    }
    jobs.push(make_job(
        &format!("cap-{suffix}"),
        "check",
        Some(good_cwd.clone()),
    ));
    let (cron_fail_id, cron_ok_id) = (format!("cron-fail-{suffix}"), format!("cron-ok-{suffix}"));
    let (cron_nocwd_id, cron_missing_id, cron_cap_id) = (
        format!("cron-nocwd-{suffix}"),
        format!("cron-missing-{suffix}"),
        format!("cron-cap-{suffix}"),
    );
    let (cron_fail_name, cron_ok_name) = (
        format!("cronjob-fail-{suffix}"),
        format!("cronjob-ok-{suffix}"),
    );
    let (cron_nocwd_name, cron_missing_name, cron_cap_name) = (
        format!("cronjob-nocwd-{suffix}"),
        format!("cronjob-missing-{suffix}"),
        format!("cronjob-cap-{suffix}"),
    );
    let fill_ids: Vec<String> = (0..8).map(|i| format!("cron-fill{i}-{suffix}")).collect();
    let fill_names: Vec<String> = (0..8)
        .map(|i| format!("cronjob-fill{i}-{suffix}"))
        .collect();
    let cron_dir = tempfile::tempdir().expect("cron tempdir");
    let cron_path = cron_dir.path().join("cron.json");
    std::fs::write(
        &cron_path,
        serde_json::to_string_pretty(&jobs).expect("serialize"),
    )
    .expect("write cron.json");
    let feed_path_for_cron = feed_path.clone();
    let cron_wanted: Vec<(String, String)> = [
        (cron_fail_id.clone(), "cron.run.end".to_string()),
        (cron_ok_id.clone(), "cron.run.end".to_string()),
        (cron_fail_id.clone(), "cron.run.start".to_string()),
        (cron_ok_id.clone(), "cron.run.start".to_string()),
        (cron_nocwd_id.clone(), "cron.run.skip".to_string()),
        (cron_missing_id.clone(), "cron.run.skip".to_string()),
        (cron_cap_id.clone(), "cron.run.skip".to_string()),
    ]
    .into_iter()
    .collect();
    let cron_wanted_len = cron_wanted.len();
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
            > = Arc::new(|prompt, _| {
                let failed = prompt == "fail-marker";
                let hold = prompt == "fill-hold";
                tokio::spawn(async move {
                    if hold {
                        std::future::pending::<String>().await
                    } else if failed {
                        "(failed: boom)".to_string()
                    } else {
                        "done ok".to_string()
                    }
                })
            });
            let scheduler = tokio::spawn(Arc::clone(&manager).start_scheduler(run_fn));
            for _ in 0..3 {
                tokio::task::yield_now().await; // let boot seeding run
            }
            tokio::time::advance(Duration::from_secs(31)).await;
            let mut found: Vec<serde_json::Value> = Vec::new();
            for _ in 0..2000 {
                let lines = feed_lines(&feed_path_for_cron);
                found = cron_wanted
                    .iter()
                    .flat_map(|(id, kind)| {
                        lines_where(&lines, kind, "correlation_id", id)
                            .into_iter()
                            .cloned()
                            .collect::<Vec<_>>()
                    })
                    .collect();
                if found.len() >= cron_wanted.len() {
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
        cron_wanted_len,
        "expected one line per pinned cron site during the drive: {cron_lines:?}"
    );

    // B1 (#1151 review): settle before counting. Every task.skipped
    // emit above is synchronous in its awaited execute() stack and
    // EventsFeed::emit is mutex-guarded write+flush, so no lag is
    // expected; the bounded poll turns any transient feed visibility
    // hiccup into a wait and a truly lost line (emit swallows I/O
    // errors by design) into a named timeout instead of an opaque
    // count mismatch.
    for agent in [
        &dependent,
        &seq_a,
        &seq_b,
        &par_budget_agent,
        &seq_budget_agent,
        &dag_abort_agent,
        &dag_a,
        &dag_b,
        &dag_c,
        &fin_agent,
    ] {
        wait_for_line(&feed_path, "task.skipped", "agent", agent, 5).await;
    }
    wait_for_line(
        &feed_path,
        "task.completed",
        "correlation_id",
        &abort_tid,
        5,
    )
    .await;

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
    // #1126's dependent + every #1137 agent-skip pin below. Roots that
    // merely fail (engine error) never emit task.skipped.
    assert_eq!(
        suffix_skips.len(),
        10,
        "dependent + seq-abort x2 + budget x2 + dag-abort + dag-budget x3 + finalize x1: {suffix_skips:?}"
    );

    // task.started (task_manager.rs:242): one per background task the
    // runner/abort paths created above.
    for (tid, desc) in [
        (&abort_tid, format!("abort-{suffix}")),
        (&runner_tid, format!("runner-{suffix}")),
    ] {
        let started = one_line(&lines, "task.started", "correlation_id", tid);
        assert_eq!(started["agent"], *tid);
        assert_eq!(started["reason"], desc);
    }

    let aborted = one_line(&lines, "task.completed", "correlation_id", &abort_tid);
    assert_eq!(aborted["agent"], abort_tid);
    assert_eq!(aborted["ok"], false);
    assert_eq!(aborted["reason"], "aborted");

    let ran = one_line(&lines, "task.completed", "correlation_id", &runner_tid);
    assert_eq!(ran["agent"], runner_tid);
    assert_eq!(ran["ok"], runner_ok, "ok must mirror the terminal status");

    // Sequence-abort sweep (executor.rs:2090): both agents skipped
    // by the per-iteration abort branch before any spawn.
    for id in [&seq_a, &seq_b] {
        let line = one_line(&lines, "task.skipped", "agent", id);
        assert_eq!(line["correlation_id"], seq_team_id);
        assert_eq!(line["reason"], "Team aborted");
    }

    let par_budget_line = one_line(&lines, "task.skipped", "agent", &par_budget_agent);
    assert_eq!(par_budget_line["correlation_id"], par_budget_team_id);
    assert!(
        par_budget_line["reason"]
            .as_str()
            .is_some_and(|r| r.contains("budget")),
        "parallel budget reason must name the budget: {:?}",
        par_budget_line["reason"]
    );

    let seq_budget_line = one_line(&lines, "task.skipped", "agent", &seq_budget_agent);
    assert_eq!(seq_budget_line["correlation_id"], seq_budget_team_id);
    assert!(
        seq_budget_line["reason"]
            .as_str()
            .is_some_and(|r| r.contains("budget")),
        "sequence budget reason must name the budget: {:?}",
        seq_budget_line["reason"]
    );

    let dag_abort_line = one_line(&lines, "task.skipped", "agent", &dag_abort_agent);
    assert_eq!(dag_abort_line["correlation_id"], dag_abort_team_id);
    assert_eq!(dag_abort_line["reason"], "Team aborted");

    // Finalize sweep (executor.rs:1762): the preset-Running agent's
    // only skip line — the DAG abort branch left it non-terminal.
    let fin_line = one_line(&lines, "task.skipped", "agent", &fin_agent);
    assert_eq!(fin_line["correlation_id"], fin_team_id);
    assert_eq!(fin_line["reason"], "Team aborted");

    // DAG budget: A (executor.rs:2433), B and C (the :2440 sweep) all
    // share the breach reason — `skip_dependents` is transitive, so
    // failing A marks B and C Skipped with the budget reason before
    // the sweep emits for them. The :2635 unreachable sweep is
    // shadowed in this construction: the budget fail path marks
    // downstream nodes Skipped first (the sweep is classified keep,
    // #1152 — reachable via the capability-error merge path — and
    // pinned in the lib dispatch_pinning_tests).
    for id in [&dag_a, &dag_b, &dag_c] {
        let line = one_line(&lines, "task.skipped", "agent", id);
        assert_eq!(line["correlation_id"], dag_budget_team_id);
        assert!(
            line["reason"]
                .as_str()
                .is_some_and(|r| r.contains("budget")),
            "DAG budget reason must name the budget: {:?}",
            line["reason"]
        );
    }

    let wake_skipped = one_line(&lines, "wake.skipped", "agent", &sub_name);
    assert_eq!(wake_skipped["event_kind"], wake_kind);
    assert!(
        wake_skipped["reason"]
            .as_str()
            .is_some_and(|r| r.contains("runner")),
        "expected the no-runner guard reason, got: {:?}",
        wake_skipped["reason"]
    );

    // trigger, unknown target (wake.rs:586): agent is the raw target.
    let ghost_line = one_line(&lines, "wake.skipped", "agent", &ghost_target);
    assert_eq!(ghost_line["event_kind"], trigger_kind);
    assert!(
        ghost_line["reason"]
            .as_str()
            .is_some_and(|r| r.contains("No wake subscription")),
        "expected the resolve failure, got: {:?}",
        ghost_line["reason"]
    );

    // trigger, known subscription (wake.rs:593).
    let trigger_line = one_line(&lines, "wake.skipped", "agent", &trigger_sub);
    assert_eq!(trigger_line["event_kind"], trigger_kind);
    assert!(
        trigger_line["reason"]
            .as_str()
            .is_some_and(|r| r.contains("runner")),
        "expected the no-runner guard reason, got: {:?}",
        trigger_line["reason"]
    );

    // fire_inline, no runner (wake.rs:612).
    let inline_agent = format!("inline:{inline_label}");
    let inline_line = one_line(&lines, "wake.skipped", "agent", &inline_agent);
    assert_eq!(inline_line["event_kind"], "callback");
    assert_eq!(inline_line["reason"], "wake runner not installed");

    // fire_inline, busy (wake.rs:619): only the busy refusal emits;
    // the first (successful) fire emits session.wake, not a skip.
    let busy_agent = format!("inline:{busy_label}");
    let busy_line = one_line(&lines, "wake.skipped", "agent", &busy_agent);
    assert_eq!(busy_line["event_kind"], "callback");
    assert_eq!(busy_line["reason"], "max concurrent wakes busy");

    // cron.run.start (cron.rs:490) for the failed and successful runs.
    for (id, name) in [
        (&cron_fail_id, &cron_fail_name),
        (&cron_ok_id, &cron_ok_name),
    ] {
        let line = one_line(&lines, "cron.run.start", "correlation_id", id);
        assert_eq!(line["agent"], *name);
        assert!(line.get("reason").is_none(), "run.start carries no reason");
    }
    for (id, name) in fill_ids.iter().zip(fill_names.iter()) {
        let line = one_line(&lines, "cron.run.start", "correlation_id", id);
        assert_eq!(line["agent"], *name);
    }

    // cron.run.skip x3 shapes.
    let nocwd = one_line(&lines, "cron.run.skip", "correlation_id", &cron_nocwd_id);
    assert_eq!(nocwd["agent"], cron_nocwd_name);
    assert_eq!(nocwd["reason"], "no-working-directory");

    let missing = one_line(&lines, "cron.run.skip", "correlation_id", &cron_missing_id);
    assert_eq!(missing["agent"], cron_missing_name);
    assert_eq!(missing["reason"], "working-directory-missing");

    let capped = one_line(&lines, "cron.run.skip", "correlation_id", &cron_cap_id);
    assert_eq!(capped["agent"], cron_cap_name);
    assert_eq!(capped["reason"], "concurrency-cap");

    let cron_end = one_line(&lines, "cron.run.end", "correlation_id", &cron_fail_id);
    assert_eq!(cron_end["agent"], cron_fail_name);
    assert_eq!(
        cron_end["ok"], false,
        "in-band (failed: …) must classify ok=false"
    );

    // Cron success path (cron.rs:511-518): a healthy result must
    // classify ok=true — a constant run_ok=false regression fails here.
    let cron_ok = one_line(&lines, "cron.run.end", "correlation_id", &cron_ok_id);
    assert_eq!(cron_ok["agent"], cron_ok_name);
    assert_eq!(
        cron_ok["ok"], true,
        "successful cron result must classify ok=true"
    );
}

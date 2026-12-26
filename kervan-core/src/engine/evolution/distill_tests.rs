//! Hermetic tests for trajectory → Experience distillation (#1364).
//! Tempdir stores and a stub `ExperienceModel` seam only — no network and no
//! real `~/.kervan`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use crate::engine::evolution::distill::{
    build_distillation_prompt, experience_topic_key, is_distillable, parse_distillation,
    select_cheap_model, ExperienceDistiller, ExperienceModel, EXPERIENCE_IMPORTANCE,
};
use crate::engine::evolution::{
    EvolutionEngine, Trajectory, TrajectoryAction, TrajectoryOutcome, TRAJECTORY_FILE,
    TRAJECTORY_SCHEMA_VERSION,
};
use crate::engine::memory::{
    parse_category, DecayConfig, MemoryCategory, MemoryStore, MemoryStoreRegistry,
    MemoryWritePolicy,
};

struct StubModel {
    responses: Mutex<VecDeque<Result<String, String>>>,
    calls: Arc<AtomicUsize>,
    entered: Option<Arc<tokio::sync::Notify>>,
    release: Option<Arc<tokio::sync::Notify>>,
}

impl StubModel {
    fn new(responses: Vec<Result<String, String>>) -> (Arc<Self>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let model = Arc::new(Self {
            responses: Mutex::new(responses.into()),
            calls: Arc::clone(&calls),
            entered: None,
            release: None,
        });
        (model, calls)
    }

    fn gated(
        responses: Vec<Result<String, String>>,
    ) -> (
        Arc<Self>,
        Arc<AtomicUsize>,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
    ) {
        let (model, calls) = Self::new(responses);
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        // Rebuild with gate fields set (Arc::get_mut unavailable while shared).
        let mut model = Arc::try_unwrap(model).ok().expect("unique");
        model.entered = Some(Arc::clone(&entered));
        model.release = Some(Arc::clone(&release));
        (Arc::new(model), calls, entered, release)
    }
}

#[async_trait]
impl ExperienceModel for StubModel {
    async fn complete(
        &self,
        _prompt: String,
        model: String,
        _timeout_secs: u64,
    ) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(model, "cheap-test-model");
        if let Some(entered) = &self.entered {
            entered.notify_one();
        }
        if self.calls.load(Ordering::SeqCst) == 1 {
            if let Some(release) = &self.release {
                release.notified().await;
            }
        }
        self.responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
            .unwrap_or_else(|| Err("stub exhausted".to_string()))
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    engine: Arc<EvolutionEngine>,
    store: Arc<MemoryStore>,
    distiller: Arc<ExperienceDistiller>,
}

impl Fixture {
    /// Wait until the fire-and-forget task has released the single-flight
    /// slot, i.e. its model call, parse and store write have all finished.
    async fn wait_for_idle(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.distiller.is_in_flight() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("distillation task did not finish in time");
    }
}

fn fixture(config: DecayConfig, model: Arc<dyn ExperienceModel>) -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let store = Arc::new(MemoryStore::load_with_path(path.clone()));
    let registry = MemoryStoreRegistry::with_default_path(Arc::clone(&store), path);
    registry.set_decay_config_all(config);
    let engine = Arc::new(EvolutionEngine::with_base_dir(dir.path().join("evolution")));
    let distiller = Arc::new(ExperienceDistiller::new(
        model,
        "cheap-test-model".to_string(),
        5,
        registry.clone(),
    ));
    engine.install_experience_distiller(Arc::clone(&distiller));
    Fixture {
        _dir: dir,
        engine,
        store,
        distiller,
    }
}

fn distill_config() -> DecayConfig {
    DecayConfig {
        temporal_enabled: true,
        write_policy: MemoryWritePolicy::Assist,
        experience_distillation: true,
        ..DecayConfig::default()
    }
}

fn trajectory(id: &str, outcome: TrajectoryOutcome) -> Trajectory {
    Trajectory {
        id: id.to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        cwd: String::new(),
        user_prompt: "fix the failing build".to_string(),
        assistant_actions: vec![TrajectoryAction {
            tool_name: "Bash".to_string(),
            input_summary: "cargo test".to_string(),
            output_summary: "error E0425: unresolved name".to_string(),
            is_error: true,
        }],
        outcome,
        tool_count: 1,
        duration_ms: 1000,
        user_rating: None,
        schema_version: TRAJECTORY_SCHEMA_VERSION,
        agent_label: None,
        parent_turn_id: None,
        session_id: None,
        team_id: None,
        task_id: None,
    }
}

fn distillation(title: &str, content: &str) -> String {
    format!("Title: {title}\nDescription: context for {title}\nContent: {content}")
}

async fn wait_for_entries(
    store: &MemoryStore,
    expected: usize,
) -> Vec<crate::engine::memory::MemoryEntry> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let entries = store.list().await;
            if entries.len() >= expected {
                return entries;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("distillation did not finish in time")
}

async fn wait_for_calls(calls: &AtomicUsize, expected: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while calls.load(Ordering::SeqCst) < expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("model call did not happen in time");
}

#[test]
fn category_and_topic_helpers_are_stable() {
    assert_eq!(parse_category("experience"), MemoryCategory::Experience);
    assert_eq!(parse_category("EXP"), MemoryCategory::Experience);
    assert_eq!(MemoryCategory::Experience.to_string(), "experience");
    assert_eq!(
        serde_json::to_string(&MemoryCategory::Experience).unwrap(),
        "\"experience\""
    );
    assert_eq!(
        experience_topic_key("  Fix   Foo  "),
        experience_topic_key("fix foo")
    );
    assert!(experience_topic_key("fix foo").starts_with("exp:"));
    assert!(!is_distillable(&TrajectoryOutcome::Aborted));
    assert!(!is_distillable(&TrajectoryOutcome::MaxTurns));
    assert!(is_distillable(&TrajectoryOutcome::Completed {
        final_text_preview: String::new()
    }));
    assert!(is_distillable(&TrajectoryOutcome::Error {
        code: "api_error".into(),
        message: "timeout".into()
    }));
    assert_eq!(select_cheap_model("opus", &[]), "opus");
    assert_eq!(
        select_cheap_model(
            "opus",
            &["sonnet".into(), "claude-3-5-haiku-20241022".into()]
        ),
        "claude-3-5-haiku-20241022"
    );
}

#[test]
fn parse_distillation_accepts_labels_and_continuation_lines() {
    let parsed = parse_distillation(
        "title: Retry flaky cargo test\n\
         description: cargo test failed once\n\
         content: Use cargo test --locked\n\
         after installing the pinned toolchain",
    )
    .unwrap();
    assert_eq!(parsed.title, "Retry flaky cargo test");
    assert_eq!(parsed.description, "cargo test failed once");
    assert_eq!(
        parsed.content,
        "Use cargo test --locked after installing the pinned toolchain"
    );
    assert!(parse_distillation("no labels here").is_err());
    assert!(parse_distillation("Title: Only a title").is_err());
    let prompt = build_distillation_prompt(&trajectory(
        "t1",
        TrajectoryOutcome::Error {
            code: "api_error".into(),
            message: "timeout".into(),
        },
    ));
    assert!(prompt.contains("error E0425"));
    assert!(prompt.contains("failed (api_error: timeout)"));
    assert!(prompt.contains("Title:"));
}

#[tokio::test]
async fn experience_roundtrips_through_tool_fragment_and_search() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(MemoryStore::load_with_path(dir.path().join("memory.jsonl")));
    let content = "When cargo test reports E0425, check the renamed symbol in lib.rs";
    store
        .add_with_topic(
            content.to_string(),
            MemoryCategory::Experience,
            "auto".to_string(),
            0.7,
            Some("exp:manual".to_string()),
        )
        .await
        .expect("experience write");
    assert_eq!(store.stats().await.experiences, 1);

    let fragment = store.build_prompt_fragment().await.expect("fragment");
    assert!(fragment.contains("## Experience"), "{fragment}");
    assert!(fragment.contains(content), "{fragment}");

    let hits = store
        .search_scored("E0425", Some(MemoryCategory::Experience), false, 5)
        .await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].1.category, MemoryCategory::Experience);
    assert!(store
        .search_scored("E0425", Some(MemoryCategory::Decision), false, 5)
        .await
        .is_empty());
}

#[tokio::test]
async fn experience_only_store_renders_within_shared_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = MemoryStore::load_with_path(dir.path().join("memory.jsonl"));
    for i in 0..4 {
        store
            .add(
                format!("lesson {i}: {}", "x".repeat(100)),
                MemoryCategory::Experience,
                "evolution:t".to_string(),
            )
            .await
            .expect("write");
    }
    let config = DecayConfig {
        prompt_char_budget: 250,
        endpoint_repeat: false,
        ..DecayConfig::default()
    };
    let fragment = store
        .build_prompt_fragment_with(&config)
        .await
        .expect("fragment");
    assert!(fragment.contains("## Experience"), "{fragment}");
    assert!(fragment.contains("[2/4 memories"), "{fragment}");
    assert!(
        fragment.contains("lower-priority memories not shown"),
        "{fragment}"
    );
}

#[tokio::test]
async fn terminal_trajectory_distills_once_and_revised_lesson_supersedes() {
    let (model, calls) = StubModel::new(vec![
        Ok(distillation(
            "Fix E0425",
            "Check the renamed symbol in lib.rs",
        )),
        Ok(distillation(
            "Fix E0425",
            "Check the renamed symbol in lib.rs",
        )),
        Ok(distillation(
            "Fix E0425",
            "Run cargo check first to find the renamed symbol",
        )),
    ]);
    let fx = fixture(distill_config(), model);
    let completed = trajectory(
        "traj-1",
        TrajectoryOutcome::Completed {
            final_text_preview: "fixed".into(),
        },
    );

    fx.engine.record_trajectory(completed.clone()).await;
    let entries = wait_for_entries(&fx.store, 1).await;
    fx.wait_for_idle().await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].category, MemoryCategory::Experience);
    assert_eq!(entries[0].source, "evolution:traj-1");
    assert_eq!(entries[0].importance, EXPERIENCE_IMPORTANCE);
    assert_eq!(entries[0].content, "Check the renamed symbol in lib.rs");
    assert!(entries[0].topic_key.as_deref().unwrap().starts_with("exp:"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(fx.engine.base_dir.join(TRAJECTORY_FILE).exists());

    // Same title + same content: no-op, no second entry.
    fx.engine.record_trajectory(completed.clone()).await;
    wait_for_calls(&calls, 2).await;
    fx.wait_for_idle().await;
    assert_eq!(fx.store.list().await.len(), 1);

    // Same title + changed content: supersedes, one active version.
    fx.engine
        .record_trajectory(trajectory(
            "traj-2",
            TrajectoryOutcome::Error {
                code: "build_error".into(),
                message: "E0425".into(),
            },
        ))
        .await;
    wait_for_calls(&calls, 3).await;
    fx.wait_for_idle().await;
    // `list()` hides closed versions, so inspect the persisted JSONL to
    // assert the supersede chain and that exactly one version stays active.
    let raw = tokio::fs::read_to_string(fx.store.file_path().await)
        .await
        .expect("memory.jsonl");
    let rows: Vec<crate::engine::memory::MemoryEntry> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("entry line"))
        .collect();
    assert_eq!(rows.len(), 2, "one successor appended");
    assert_eq!(rows[0].topic_key, rows[1].topic_key);
    assert!(rows[0].valid_until.is_some(), "predecessor closed");
    assert_eq!(rows[1].source, "evolution:traj-2");
    assert_eq!(rows[1].supersedes.as_deref(), Some(rows[0].id.as_str()));
    assert_eq!(fx.store.list().await.len(), 1, "one active version");
    assert_eq!(
        fx.store.list().await[0].content,
        "Run cargo check first to find the renamed symbol"
    );
}

#[tokio::test]
async fn distillation_off_makes_no_model_call_and_writes_nothing() {
    let (model, calls) = StubModel::new(vec![Ok(distillation("lesson", "content"))]);
    let mut config = distill_config();
    config.experience_distillation = false;
    let fx = fixture(config, model);
    fx.engine
        .record_trajectory(trajectory(
            "t-off",
            TrajectoryOutcome::Completed {
                final_text_preview: "ok".into(),
            },
        ))
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(fx.store.list().await.is_empty());
    assert!(fx.engine.base_dir.join(TRAJECTORY_FILE).exists());
}

#[tokio::test]
async fn model_failure_releases_single_flight_gate_for_next_trajectory() {
    let (model, calls) = StubModel::new(vec![
        Err("stubbed model timeout".to_string()),
        Ok(distillation(
            "Recovered",
            "Retry once after a transient error",
        )),
    ]);
    let fx = fixture(distill_config(), model);
    fx.engine
        .record_trajectory(trajectory(
            "t-fail",
            TrajectoryOutcome::Completed {
                final_text_preview: "ok".into(),
            },
        ))
        .await;
    wait_for_calls(&calls, 1).await;
    fx.wait_for_idle().await;
    assert!(fx.store.list().await.is_empty());
    assert!(fx.engine.base_dir.join(TRAJECTORY_FILE).exists());

    fx.engine
        .record_trajectory(trajectory(
            "t-next",
            TrajectoryOutcome::Completed {
                final_text_preview: "ok".into(),
            },
        ))
        .await;
    let entries = wait_for_entries(&fx.store, 1).await;
    assert_eq!(entries[0].source, "evolution:t-next");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn single_flight_gate_drops_overlapping_trajectories() {
    let (model, calls, entered, release) = StubModel::gated(vec![
        Ok(distillation("First", "first lesson")),
        Ok(distillation("Second", "second lesson")),
    ]);
    let fx = fixture(distill_config(), model);
    fx.engine
        .record_trajectory(trajectory(
            "t-1",
            TrajectoryOutcome::Completed {
                final_text_preview: "ok".into(),
            },
        ))
        .await;
    entered.notified().await;
    // While the first model call is still running, a second trajectory must
    // not start another model call.
    fx.engine
        .record_trajectory(trajectory(
            "t-2",
            TrajectoryOutcome::Completed {
                final_text_preview: "ok".into(),
            },
        ))
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    release.notify_one();
    wait_for_entries(&fx.store, 1).await;
    fx.wait_for_idle().await;
    assert_eq!(fx.store.list().await[0].source, "evolution:t-1");

    // Gate released: the next trajectory still processes.
    fx.engine
        .record_trajectory(trajectory(
            "t-3",
            TrajectoryOutcome::Completed {
                final_text_preview: "ok".into(),
            },
        ))
        .await;
    let entries = wait_for_entries(&fx.store, 2).await;
    assert_eq!(entries[1].source, "evolution:t-3");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn non_terminal_outcomes_are_not_distilled() {
    let (model, calls) = StubModel::new(vec![Ok(distillation("Never", "should not be written"))]);
    let fx = fixture(distill_config(), model);
    fx.engine
        .record_trajectory(trajectory("t-abort", TrajectoryOutcome::Aborted))
        .await;
    fx.engine
        .record_trajectory(trajectory("t-max", TrajectoryOutcome::MaxTurns))
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(fx.store.list().await.is_empty());
}

#[tokio::test]
async fn distilled_content_still_passes_memory_security_scan() {
    let (model, calls) = StubModel::new(vec![Ok(distillation(
        "Leaked",
        &format!("Use token sk-{}", "A".repeat(30)),
    ))]);
    let fx = fixture(distill_config(), model);
    fx.engine
        .record_trajectory(trajectory(
            "t-secret",
            TrajectoryOutcome::Completed {
                final_text_preview: "ok".into(),
            },
        ))
        .await;
    wait_for_calls(&calls, 1).await;
    fx.wait_for_idle().await;
    assert!(fx.store.list().await.is_empty(), "secret must be rejected");
    assert_eq!(fx.store.stats().await.experiences, 0);
}

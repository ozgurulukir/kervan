//! Dispatch-seam pinning tests for `TeamExecutor` (#958): per-mode
//! preamble-failure close behavior and DAG pool-before-preamble
//! ordering. Split into a submodule companion so the allowlist-pinned
//! `executor.rs` grows only by the module decl below (file-length
//! ratchet); the inline `team_budget_tests` module keeps the
//! budget-skip pins.

use super::dispatch::SpawnDispatch;
use super::*;
use crate::api::protocol::ApiClientConfig;
use crate::tools::trait_def::{
    JsonSchema, ProgressSender, ToolContext, ToolError, ToolPermissionCheckResult, ToolResult,
};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::Mutex;

fn make_api_client() -> Arc<UnifiedClient> {
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }))
}

/// #958 dispatch-seam pinning: a preamble failure (worktree
/// isolation on a non-git cwd) must close the team identically in
/// every mode — `close_team` + early return, agents still
/// `Pending`, registry terminal `Failed`. The
/// parallel arm was pinned by
/// `preflight_failure_persists_terminal_status_to_registry` (#642);
/// sequence/DAG kept their own close arms through the #1045
/// preamble extraction, so pin all three here before the
/// `dispatch_agent` seam lands. The empty capability pool is
/// injected so the DAG arm never reads the on-disk peers registry.
#[tokio::test]
async fn preamble_failure_closes_team_in_every_mode() {
    for mode in [TeamMode::Parallel, TeamMode::Sequence, TeamMode::Dag] {
        let gitless = tempfile::tempdir().unwrap();
        // Hermetic: `for_test()` leaves `sessions_dir` unset, and
        // `execute()`'s tail would otherwise fall back to the real
        // state root and upsert registry entries there.
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.sessions_dir = Some(gitless.path().join("sessions"));
        let executor = TeamExecutor::new(
            make_api_client(),
            vec![],
            gitless.path().to_path_buf(),
            "test-model".to_string(),
            kit,
        )
        .with_node_capability_pool(vec![]);
        assert!(
            !crate::engine::team::worktree::WorktreeManager::is_git_repo(gitless.path()).await,
            "{mode}: tempdir must not be a git repository"
        );

        let mut team = executor
            .create_team(
                "Preamble failure".to_string(),
                TeamConfig {
                    mode: mode.clone(),
                    ..Default::default()
                }
                .with_worktree_isolation(true),
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "Task 1"))
            .await
            .unwrap();
        let team_id = team.id.clone();

        let result =
            tokio::time::timeout(std::time::Duration::from_secs(10), executor.execute(team))
                .await
                .expect("preamble failure must return promptly, not hang");
        assert!(!result.success, "{mode}: preamble failure must fail");
        assert!(
            matches!(result.team.status, TeamStatus::Failed),
            "{mode}: returned team must show the terminal status, got {:?}",
            result.team.status
        );
        let error = result.error.clone().expect("preamble error surfaced");
        assert!(
            error.contains("is not a git repository"),
            "{mode}: got: {error}"
        );
        // No duration pin: `execute()` stamps elapsed wall time over
        // the mode's own 0, so the value is timing, not semantics.
        // Agents still `Pending` below is the no-agent-ran proof.
        for agent in &result.team.agents {
            assert_eq!(
                agent.status,
                SubAgentStatus::Pending,
                "{mode}: agent {} never started",
                agent.id
            );
        }

        let stored = executor.get_team_status(&team_id).await.unwrap();
        assert!(
            matches!(stored.status, TeamStatus::Failed),
            "{mode}: registry must show the terminal status, got {:?}",
            stored.status
        );
    }
}

/// #958 dispatch-seam pinning: DAG builds the capability pool
/// (reading the peers registry) *before* preamble target-branch
/// resolution, while parallel builds it after (sequence ordering
/// stays unpinned — only its close behavior is pinned above).
/// Parking the registry write lock therefore stops a DAG run from
/// finishing, but a parallel run on a gitless isolated team still
/// fails fast in the preamble without ever touching the registry.
/// The park assertion proves only "did not finish while the lock
/// was held" — the safe direction (no false-fail for correct
/// code); a preamble-first regression whose git spawn outlasts
/// the window would false-pass until the `dispatch_agent` seam
/// gives a deterministic pool-build hook. The slug-before-
/// preamble half has no observable side effect and stays unpinned.
#[tokio::test]
async fn dag_pool_build_precedes_preamble_parallel_does_not() {
    async fn gitless_executor(
        registry: std::sync::Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>>,
    ) -> (std::sync::Arc<TeamExecutor>, tempfile::TempDir) {
        let gitless = tempfile::tempdir().unwrap();
        assert!(
            !crate::engine::team::worktree::WorktreeManager::is_git_repo(gitless.path()).await,
            "tempdir must not be a git repository"
        );
        // Hermetic sessions dir, as in the preamble-failure test.
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.sessions_dir = Some(gitless.path().join("sessions"));
        // No capability-pool injection: that short-circuits the
        // registry read this test parks on.
        let executor = TeamExecutor::new(
            make_api_client(),
            vec![],
            gitless.path().to_path_buf(),
            "test-model".to_string(),
            kit,
        )
        .with_mesh_peers(registry);
        (std::sync::Arc::new(executor), gitless)
    }

    async fn gitless_team(executor: &TeamExecutor, mode: TeamMode) -> (AgentTeam, String) {
        let mut team = executor
            .create_team(
                "Ordering probe".to_string(),
                TeamConfig {
                    mode,
                    ..Default::default()
                }
                .with_worktree_isolation(true),
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "Task 1"))
            .await
            .unwrap();
        let team_id = team.id.clone();
        (team, team_id)
    }

    fn empty_registry(
        dir: &tempfile::TempDir,
    ) -> std::sync::Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>> {
        let registry =
            crate::mesh::PeerRegistry::load_or_create(dir.path().join("mesh_peers.json"))
                .expect("fixture registry");
        std::sync::Arc::new(tokio::sync::RwLock::new(registry))
    }

    // DAG: parks in the pool builder while the write lock is held.
    let reg_dir = tempfile::tempdir().unwrap();
    let registry = empty_registry(&reg_dir);
    let (executor, _gitless) = gitless_executor(std::sync::Arc::clone(&registry)).await;
    let (team, team_id) = gitless_team(&executor, TeamMode::Dag).await;
    let guard = registry.write().await;
    let mut handle = {
        let executor = std::sync::Arc::clone(&executor);
        tokio::spawn(async move { executor.execute(team).await })
    };
    let parked = tokio::time::timeout(std::time::Duration::from_millis(300), &mut handle)
        .await
        .is_err();
    assert!(
        parked,
        "DAG execution must not finish while the registry write lock is held (pool build parks on it)"
    );
    drop(guard);
    let result = handle.await.expect("DAG task panicked");
    assert!(!result.success);
    assert!(
        result
            .error
            .unwrap_or_default()
            .contains("is not a git repository"),
        "after the pool build the preamble fails as usual"
    );
    let stored = executor.get_team_status(&team_id).await.unwrap();
    assert!(matches!(stored.status, TeamStatus::Failed));

    // Parallel control: same held lock, preamble fails immediately.
    let reg_dir = tempfile::tempdir().unwrap();
    let registry = empty_registry(&reg_dir);
    let (executor, _gitless) = gitless_executor(std::sync::Arc::clone(&registry)).await;
    let (team, _team_id) = gitless_team(&executor, TeamMode::Parallel).await;
    let _guard = registry.write().await;
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), executor.execute(team))
        .await
        .expect("parallel preamble must not park on the peers registry");
    assert!(!result.success);
    assert!(result
        .error
        .unwrap_or_default()
        .contains("is not a git repository"));
}

// ── #958 sequence merge-chaining pin (#641 contract) ──────────────────────
//
// Executor-level through `execute_sequence`: agent 1 runs locally in its
// own worktree and writes `chained.txt` (via a fake tool driven by a
// scripted Anthropic SSE server — the same loopback harness shape as
// `turn_loop_control_tests::spawn_sse_server`). The per-agent harvest in
// sequence mode must commit + merge agent 1's branch into the target
// BEFORE agent 2's worktree is created, so agent 2's worktree (branched
// from HEAD) already contains `chained.txt` when agent 2 runs. Removing
// or neutering the merge step in `execute_sequence` (executor.rs
// per-agent harvest) makes agent 2's read miss the file and fails here.

fn sse_frame(payload: &str) -> String {
    format!("data: {payload}\n\n")
}

fn sse_text_turn(text: &str) -> String {
    let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#,
    ));
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":{escaped}}}}}"#
    )));
    out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
    out.push_str(&sse_frame(
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
    out
}

fn sse_tool_turn(tool: &str, tool_id: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_start","index":0,"content_block":{{"type":"tool_use","name":"{tool}","id":"{tool_id}"}}}}"#
    )));
    // Explicit `{}`: an empty buffer is a dropped call at ingest (#1183).
    out.push_str(&sse_frame(
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{}"}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
    out.push_str(&sse_frame(
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
    out
}

/// Scripted loopback Anthropic SSE server: each API call pops the next
/// queued body. The request is drained by Content-Length so reqwest
/// never sees a reset mid-send; the reply is independent of it.
fn spawn_sse_server(bodies: Vec<String>) -> String {
    let queue = Arc::new(Mutex::new(bodies.into_iter().collect::<VecDeque<_>>()));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            // Drain headers, then exactly Content-Length body bytes.
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut header_end = None;
            while header_end.is_none() {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                    }
                }
            }
            if let Some(end) = header_end {
                let headers = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let want = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                let mut have = buf.len() - end;
                while have < want {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => have += n,
                    }
                }
            }
            let body = queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
                .unwrap_or_else(|| sse_text_turn("script exhausted"));
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    format!("http://{addr}")
}

fn empty_schema() -> JsonSchema {
    JsonSchema {
        schema_type: "object".to_string(),
        properties: None,
        required: None,
        description: None,
    }
}

/// Fake mutating tool: writes `chained.txt` into the call context cwd
/// (the agent's worktree) and records `cwd|content` for assertions.
/// Self-grants permission like the query-loop `ProbeTool` precedent so
/// the headless sub-agent engine does not fail closed.
struct ChainWriteTool {
    seen: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Tool for ChainWriteTool {
    fn name(&self) -> &str {
        "ChainWrite"
    }

    fn input_schema(&self) -> JsonSchema {
        empty_schema()
    }

    fn prompt(&self) -> String {
        "Writes chained.txt into the agent cwd".to_string()
    }

    async fn call(
        &self,
        _input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let content = "from-agent1\n";
        let path = context.cwd.join("chained.txt");
        std::fs::write(&path, content).map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(format!("{}|{content}", context.cwd.display()));
        Ok(ToolResult {
            data: serde_json::json!({ "written": "chained.txt" }),
            is_error: false,
        })
    }

    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
        }
    }
}

/// Fake read-only tool: records what `chained.txt` contains in the call
/// context cwd (or `MISSING`) — the observation channel for whether
/// agent 2's worktree was branched after agent 1's merge landed.
struct ChainReadTool {
    seen: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Tool for ChainReadTool {
    fn name(&self) -> &str {
        "ChainRead"
    }

    fn input_schema(&self) -> JsonSchema {
        empty_schema()
    }

    fn prompt(&self) -> String {
        "Reads chained.txt from the agent cwd".to_string()
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    async fn call(
        &self,
        _input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let path = context.cwd.join("chained.txt");
        let content = std::fs::read_to_string(&path).unwrap_or_else(|_| "MISSING".to_string());
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(content.clone());
        Ok(ToolResult {
            data: serde_json::json!({ "content": content }),
            is_error: false,
        })
    }

    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
        }
    }
}

async fn git_ok(root: &Path, args: &[&str]) {
    let out = crate::utils::command::run_command_async("git", args, Some(root))
        .await
        .unwrap();
    assert!(out.success(), "git {args:?} failed: {}", out.stderr);
}

async fn init_chain_repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    git_ok(&root, &["init", "-b", "main"]).await;
    git_ok(&root, &["config", "user.name", "Kervan Test"]).await;
    git_ok(&root, &["config", "user.email", "test@kervan.local"]).await;
    git_ok(&root, &["config", "core.autocrlf", "false"]).await;
    std::fs::write(root.join("README.md"), "# chain test\n").unwrap();
    git_ok(&root, &["add", "README.md"]).await;
    git_ok(&root, &["commit", "-m", "initial commit"]).await;
    (dir, root)
}

#[tokio::test]
async fn sequence_merge_chaining_agent_two_sees_agent_one_work() {
    let (_repo_dir, repo) = init_chain_repo().await;
    let sessions_dir = tempfile::tempdir().unwrap();
    let base_url = spawn_sse_server(vec![
        sse_tool_turn("ChainWrite", "toolu_1"),
        sse_text_turn("agent1 done"),
        sse_tool_turn("ChainRead", "toolu_2"),
        sse_text_turn("agent2 done"),
    ]);
    let write_seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let read_seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(ChainWriteTool {
            seen: Arc::clone(&write_seen),
        }),
        Arc::new(ChainReadTool {
            seen: Arc::clone(&read_seen),
        }),
    ];
    let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: Some(base_url),
        api_path: None,
    }));
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.sessions_dir = Some(sessions_dir.path().join("sessions"));
    let executor = TeamExecutor::new(
        api_client,
        tools,
        repo.clone(),
        "test-model".to_string(),
        kit,
    )
    .with_node_capability_pool(vec![]);
    let mut team = executor
        .create_team(
            "chain work".to_string(),
            TeamConfig {
                mode: TeamMode::Sequence,
                ..Default::default()
            }
            .with_worktree_isolation(true),
        )
        .await
        .unwrap();
    executor
        .add_agent(&mut team, SubAgent::new("a1", "write the file"))
        .await
        .unwrap();
    executor
        .add_agent(&mut team, SubAgent::new("a2", "read the file"))
        .await
        .unwrap();

    let result = tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
        .await
        .expect("sequence execution must finish promptly");
    assert!(
        result.success,
        "sequence chain must succeed: {:?} agents: {:?}",
        result.error,
        result
            .team
            .agents
            .iter()
            .map(|a| (a.id.clone(), a.status.clone(), a.error.clone()))
            .collect::<Vec<_>>()
    );
    for agent in &result.team.agents {
        assert_eq!(
            agent.status,
            SubAgentStatus::Completed,
            "agent {} must complete locally in its worktree: {:?}",
            agent.id,
            agent.error
        );
    }
    // Agent 1 wrote inside its own worktree, not the repo root.
    let writes = write_seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(writes.len(), 1, "exactly one ChainWrite call: {writes:?}");
    let (write_cwd, write_content) = writes[0].split_once('|').expect("recorded write");
    assert_eq!(write_content, "from-agent1\n");
    assert!(
        Path::new(write_cwd) != repo.as_path(),
        "agent 1 must run in its worktree, not the repo root: {write_cwd}"
    );
    assert!(
        write_cwd.contains("worktrees"),
        "agent 1 cwd must be a worktree checkout: {write_cwd}"
    );
    // The chaining contract: agent 2's worktree was branched after agent
    // 1's merge landed, so its read sees agent 1's committed file.
    let reads = read_seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(
        reads,
        vec!["from-agent1\n".to_string()],
        "agent 2 must see agent 1's merged file work"
    );
    // And the merged file is on the target branch in the repo root.
    assert_eq!(
        std::fs::read_to_string(repo.join("chained.txt")).unwrap(),
        "from-agent1\n"
    );
}

// ── #958 emit-before-skip ordering pin ────────────────────────────────────
//
// `check_budget_breach_and_emit` emits the `spawn skipped` team error
// BEFORE the mode's skip bookkeeping runs (helper doc, executor.rs).
// The observable half of that contract: an observer reacting to the
// error event sees the registry snapshot still pre-skip — agent
// `Pending`, no `skip_reason` — because the terminal persist
// (`close_team`) has not happened yet. The local `skip()` mutation
// itself is not observable through any seam (the mode runners own an
// unshared team copy; the registry lags it until `close_team`), so
// this pin covers emit-before-terminal-persist in every mode:
// moving the emit to after the terminal persist (or dropping it)
// starves the observer below and fails by timeout, while the final
// state is still `Skipped` with the budget reason.
//
// Determinism: the executor is parked in the capability-pool build
// (registry read lock, after `execute()`'s initial snapshot insert)
// while the observer takes the executor `teams` write lock. Dropping
// the registry lock lets the run reach the budget emit and then
// block on the terminal persist — the observer receives the error
// event while provably holding the pre-persist snapshot.

#[tokio::test]
async fn budget_skip_error_event_observed_before_terminal_persist_in_every_mode() {
    for mode in [TeamMode::Parallel, TeamMode::Sequence, TeamMode::Dag] {
        let dir = tempfile::tempdir().unwrap();
        let registry = std::sync::Arc::new(tokio::sync::RwLock::new(
            crate::mesh::PeerRegistry::load_or_create(dir.path().join("mesh_peers.json"))
                .expect("fixture registry"),
        ));
        let (tx, mut rx) = broadcast::channel(64);
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.sessions_dir = Some(dir.path().join("sessions"));
        // No capability-pool injection: the pool build must read the
        // peers registry so the observer can park the run on its lock.
        let executor = std::sync::Arc::new(
            TeamExecutor::new(
                make_api_client(),
                vec![],
                dir.path().to_path_buf(),
                "test-model".to_string(),
                kit,
            )
            .with_event_sender(tx)
            .with_mesh_peers(std::sync::Arc::clone(&registry)),
        );
        let mut team = executor
            .create_team(
                "Over budget".to_string(),
                TeamConfig {
                    mode: mode.clone(),
                    budget: Some(TeamBudget {
                        max_cost_usd: Some(0.0),
                        max_tokens: None,
                        max_time_secs: None,
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "burn tokens"))
            .await
            .unwrap();
        let team_id = team.id.clone();

        // Park the run in the pool build, then hold the teams lock so
        // the terminal persist cannot slip past the observation.
        let registry_guard = registry.write().await;
        let exec2 = std::sync::Arc::clone(&executor);
        let mut handle = tokio::spawn(async move { exec2.execute(team).await });
        // `Running` (not mere presence) proves `execute()`'s own
        // snapshot insert landed — `create_team`/`add_agent` already
        // left a `Pending` snapshot the poll must not mistake for it,
        // or the observer would take the teams lock before the run's
        // first insert and deadlock it there.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if matches!(
                    executor.get_team_status(&team_id).await.map(|t| t.status),
                    Some(TeamStatus::Running)
                ) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("execute() must publish its running snapshot promptly");
        let teams_guard = executor.teams.write().await;
        drop(registry_guard);

        let (ev_team_id, ev_agent_id, ev_error) =
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    match rx.recv().await {
                        Ok(TeamEvent::Error {
                            team_id,
                            agent_id,
                            error,
                        }) => break (team_id, agent_id, error),
                        Ok(_) => continue,
                        Err(e) => panic!("event stream closed before budget error: {e}"),
                    }
                }
            })
            .await
            .expect("budget error event must arrive before the terminal persist");
        assert_eq!(ev_team_id, team_id, "{mode}: error event team id");
        assert_eq!(
            ev_agent_id.as_deref(),
            Some("a1"),
            "{mode}: error event agent id"
        );
        assert!(
            ev_error.contains("spawn skipped") && ev_error.contains("budget"),
            "{mode}: error event must name the budget skip, got: {ev_error}"
        );

        // At error-event time the registry snapshot is still pre-skip:
        // the terminal persist is blocked on the lock this observer holds.
        let stored = teams_guard
            .get(&team_id)
            .expect("team snapshot present in registry");
        let agent = stored
            .get_agent("a1")
            .expect("agent present in registry snapshot");
        assert_eq!(
            agent.status,
            SubAgentStatus::Pending,
            "{mode}: observer reacting to the error event must see pre-skip state"
        );
        assert!(
            !agent.metadata.contains_key("skip_reason"),
            "{mode}: no skip bookkeeping may be visible at error-event time"
        );
        drop(teams_guard);

        let result = tokio::time::timeout(std::time::Duration::from_secs(10), &mut handle)
            .await
            .expect("budget-denied run must finish once the lock is released")
            .expect("executor task panicked");
        assert!(!result.success, "{mode}: $0.00 cap must deny the run");
        let agent = result.team.get_agent("a1").expect("agent in final team");
        assert_eq!(
            agent.status,
            SubAgentStatus::Skipped,
            "{mode}: final state must be Skipped"
        );
        let reason = agent
            .metadata
            .get("skip_reason")
            .expect("final skip reason recorded");
        assert!(
            reason.contains("budget"),
            "{mode}: final skip reason must cite budget, got: {reason}"
        );
    }
}

/// #1152 reachable construction for the DAG unreachable sweep
/// (`executor.rs:2605`): an isolated-worktree DAG whose root merge
/// fails with the `GIT_MERGE_TREE_UNAVAILABLE` capability error
/// (git < 2.38). `merge_one_agent_worktree` fails the root node but
/// deliberately skips `skip_dependents` for a capability error
/// ("leave its dependents schedulable (issue #453)") — and since the
/// root never entered the completed set, the dependent is
/// Pending-but-not-ready: exactly the stall the sweep exists for.
/// The fake `git` (injected via the kit's `merge_git_env`, NOT the
/// process-global PATH — parallel tests share PATH) delegates to the
/// real git for every subcommand except `merge-tree`, which it
/// refuses with exit 129 and unknown-option stderr — the precise
/// pre-2.38 shape that `classify_merge_preflight` buckets as a
/// capability error. The agent itself succeeds hermetically (SSE
/// fake, no tools); its worktree carries the root's seed commit so
/// the merge pre-flight is reached.
#[cfg(unix)]
#[tokio::test]
async fn capability_merge_failure_stalls_dependent_into_unreachable_sweep() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let init =
        crate::utils::command::run_command_async("git", &["init", "-b", "main"], Some(&root))
            .await
            .unwrap();
    assert!(init.success(), "git init failed: {}", init.stderr);
    std::fs::write(root.join("f.txt"), "base\n").unwrap();
    for args in [
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=Kervan Test",
            "-c",
            "user.email=test@kervan.local",
            "commit",
            "-m",
            "init",
        ][..],
    ] {
        let out = crate::utils::command::run_command_async("git", args, Some(&root))
            .await
            .unwrap();
        assert!(out.success(), "seed git {:?} failed: {}", args, out.stderr);
    }

    // Fake git: pass through to the real binary except `merge-tree`.
    let real_git = crate::utils::command::run_command_async("which", &["git"], None)
        .await
        .unwrap();
    let real_git = real_git.stdout.trim().to_string();
    let bin_dir = root.join("fake-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let fake_git = bin_dir.join("git");
    std::fs::write(
        &fake_git,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"merge-tree\" ]; then\n  echo \"error: unknown option \\`write-tree'\" >&2\n  exit 129\nfi\nexec \"{real_git}\" \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The fake git reaches ONLY the merge pre-flight, via the kit's
    // `merge_git_env` — the process-global PATH is never touched, so
    // parallel tests (e.g. sequence_merge_chaining) never see it.
    let old_path = std::env::var("PATH").unwrap_or_default();
    let fake_path = format!("{}:{}", bin_dir.display(), old_path);

    // Preflight: the fake must produce the capability error shape.
    let probe = crate::utils::command::run_command_async_with_env(
        "git",
        &["merge-tree", "--write-tree", "--name-only", "main", "main"],
        Some(&root),
        &[("PATH", &fake_path)],
    )
    .await
    .unwrap();
    assert_eq!(
        probe.status.code(),
        Some(129),
        "fake git must refuse merge-tree"
    );
    assert!(
        probe.stderr.contains("unknown option"),
        "fake git must mimic pre-2.38 stderr, got: {}",
        probe.stderr
    );

    // Hermetic agent: scripted SSE tool turn writes a file into the
    // worktree (so `commit_task` advances the branch HEAD and the
    // merge pre-flight is actually reached — a text-only turn would
    // merge as NoChanges), then ends Completed; its worktree merge
    // hits the fake git's capability error.
    let base_url = spawn_sse_server(vec![
        sse_tool_turn("ChainWrite", "toolu_1"),
        sse_text_turn("root done"),
    ]);
    let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: Some(base_url),
        api_path: None,
    }));
    let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(ChainWriteTool {
        seen: Arc::new(Mutex::new(Vec::new())),
    })];
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.sessions_dir = Some(root.join("sessions"));
    kit.merge_git_env = vec![("PATH".to_string(), fake_path.clone())];
    let executor = TeamExecutor::new(
        api_client,
        tools,
        root.clone(),
        "test-model".to_string(),
        kit,
    )
    .with_node_capability_pool(vec![]);
    let mut team = executor
        .create_team(
            "capability stall".to_string(),
            TeamConfig {
                mode: TeamMode::Dag,
                worktree: Some(crate::engine::team::worktree::WorktreeConfig {
                    enabled: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    executor
        .add_agent(&mut team, SubAgent::new("root", "root task"))
        .await
        .unwrap();
    executor
        .add_agent(
            &mut team,
            SubAgent::new("child", "child task").with_dependency("root"),
        )
        .await
        .unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(120), executor.execute(team))
        .await
        .expect("capability-stall run must finish (no hang past the sweep)");
    let root_agent = result.team.get_agent("root").expect("root agent");
    assert_eq!(
        root_agent.status,
        SubAgentStatus::Failed,
        "root must end Failed at the capability-error merge"
    );
    let root_error = root_agent.error.clone().unwrap_or_default();
    assert!(
        root_error.contains("GIT_MERGE_TREE_UNAVAILABLE"),
        "root error must name the capability code, got: {root_error}"
    );
    let child = result.team.get_agent("child").expect("child agent");
    assert_eq!(
        child.status,
        SubAgentStatus::Skipped,
        "child must be skipped by the unreachable sweep"
    );
    assert_eq!(
        child.metadata.get("skip_reason").map(String::as_str),
        Some("Unreachable: no runnable DAG node and no task in flight"),
        "child skip reason must be the sweep's, got: {:?}",
        child.metadata.get("skip_reason")
    );
    let err = result.error.clone().unwrap_or_default();
    assert!(
        err.contains("unreachable nodes: child"),
        "terminal error must name the stalled node, got: {err}"
    );
    assert!(!result.success);
}

// ── Gap pin (a): worktree-create failure divergence (#958 plan §3) ──
//
// A worktree-create failure deep in the per-agent pre-flight must
// map through the frozen table: parallel closes the team and returns
// WITHOUT failing the agent (still Pending, no fail reason);
// sequence fails the agent first (its `agent.fail` stamp survives
// the close); DAG continues — node failed + dependent NODE skipped,
// agent failed, but the dependent AGENT stays Pending (no agent
// sweep runs on this arm; see the DAG arm below), proving the loop
// did not fast-return. Injection: `WorktreeConfig.base_ref`
// naming a nonexistent ref makes `git worktree add` fail
// deterministically AFTER the preamble (target-branch resolution
// does not use `base_ref`). The capability pool is injected empty
// so locality is local and the failure is the worktree create.

async fn stale_base_ref_executor(cwd: std::path::PathBuf) -> TeamExecutor {
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.sessions_dir = Some(cwd.join("sessions-958-pina"));
    TeamExecutor::new(
        make_api_client(),
        vec![],
        cwd,
        "test-model".to_string(),
        kit,
    )
    .with_node_capability_pool(vec![])
}

fn stale_base_ref_config(mode: TeamMode) -> TeamConfig {
    TeamConfig {
        mode,
        worktree: Some(crate::engine::team::worktree::WorktreeConfig {
            enabled: true,
            base_ref: Some("nonexistent-ref-958".to_string()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[tokio::test]
async fn worktree_create_failure_maps_per_mode() {
    // Parallel: close+return, NO agent.fail (still Pending).
    {
        let (_dir, root) = init_chain_repo().await;
        let executor = stale_base_ref_executor(root.clone()).await;
        let mut team = executor
            .create_team(
                "stale base par".to_string(),
                stale_base_ref_config(TeamMode::Parallel),
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "task a1"))
            .await
            .unwrap();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
                .await
                .expect("parallel stale-base run must finish (no hang)");
        let agent = result.team.get_agent("a1").expect("a1 present");
        assert_eq!(
            agent.status,
            SubAgentStatus::Pending,
            "parallel worktree-create failure must NOT fail the agent (frozen no-fail arm), got {:?}",
            agent.status
        );
        assert!(
            agent.error.is_none(),
            "parallel worktree-create failure must leave no fail reason, got {:?}",
            agent.error
        );
        assert!(!result.success, "parallel stale-base run must fail overall");
    }
    // Sequence: agent.fail BEFORE close_team — the Failed stamp
    // survives (`close_team` only overwrites non-terminal agents).
    {
        let (_dir, root) = init_chain_repo().await;
        let executor = stale_base_ref_executor(root.clone()).await;
        let mut team = executor
            .create_team(
                "stale base seq".to_string(),
                stale_base_ref_config(TeamMode::Sequence),
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "task a1"))
            .await
            .unwrap();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
                .await
                .expect("sequence stale-base run must finish (no hang)");
        let agent = result.team.get_agent("a1").expect("a1 present");
        assert_eq!(
            agent.status,
            SubAgentStatus::Failed,
            "sequence worktree-create failure must fail the agent, got {:?}",
            agent.status
        );
        let err = agent.error.clone().unwrap_or_default();
        assert!(
            err.contains("Failed to create worktree for agent a1"),
            "sequence fail reason must name the worktree create, got: {err}"
        );
        assert!(!result.success, "sequence stale-base run must fail overall");
    }
    // DAG: continue — a1 fails; `skip_dependents` marks a2's NODE
    // Skipped (so the scheduler completes and the loop exits), but
    // the pre-flight continue arm runs no agent sweep (unlike the
    // budget arm above it), so a2's AGENT stays Pending in the
    // returned team. Frozen behavior the seam must preserve — do
    // not "fix" it into a sweep here.
    {
        let (_dir, root) = init_chain_repo().await;
        let executor = stale_base_ref_executor(root.clone()).await;
        let mut team = executor
            .create_team(
                "stale base dag".to_string(),
                stale_base_ref_config(TeamMode::Dag),
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "task a1"))
            .await
            .unwrap();
        executor
            .add_agent(
                &mut team,
                SubAgent::new("a2", "task a2").with_dependency("a1"),
            )
            .await
            .unwrap();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
                .await
                .expect("dag stale-base run must finish (no hang)");
        let a1 = result.team.get_agent("a1").expect("a1 present");
        assert_eq!(
            a1.status,
            SubAgentStatus::Failed,
            "dag worktree-create failure must fail the agent (continue arm), got {:?}",
            a1.status
        );
        let a2 = result.team.get_agent("a2").expect("a2 present");
        assert_eq!(
            a2.status,
            SubAgentStatus::Pending,
            "dag continue arm skips the dependent NODE but runs no agent sweep: a2 stays Pending (frozen), got {:?}",
            a2.status
        );
        assert!(!result.success, "dag stale-base run must fail overall");
    }
}

// ── Gap pin (b): sequence capture-before-locality ordering (#958 plan §3) ──
//
// Frozen sequence ordering: per-agent deliverable capture runs at
// the TEAM cwd BEFORE inline locality resolution (`agent.start()`
// rides along). An agent whose affinity cannot resolve must still
// carry the stamped `base_version` (capture ran) while ending
// Failed with the locality error (locality ran second and failed
// fast). Moving capture after locality — the natural unified-seam
// shape — drops the stamp and breaks this pin. The in-memory
// catalog has an empty event log, so the stamped version is "0".

#[tokio::test]
async fn sequence_capture_precedes_locality_failure() {
    let (_dir, root) = init_chain_repo().await;
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.sessions_dir = Some(root.join("sessions-958-pinb"));
    kit.catalog = Some(std::sync::Arc::new(
        crate::engine::catalog::CatalogStore::new_in_memory(),
    ));
    let executor = TeamExecutor::new(
        make_api_client(),
        vec![],
        root.clone(),
        "test-model".to_string(),
        kit,
    )
    .with_node_capability_pool(vec![]);
    let mut team = executor
        .create_team(
            "capture ordering".to_string(),
            TeamConfig {
                mode: TeamMode::Sequence,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut agent = SubAgent::new("a1", "task a1").with_node_affinity("no-such-node-958");
    agent
        .metadata
        .insert("output_file".to_string(), "out.txt".to_string());
    executor.add_agent(&mut team, agent).await.unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
        .await
        .expect("capture-ordering run must finish (no hang)");
    let agent = result.team.get_agent("a1").expect("a1 present");
    assert_eq!(
        agent.status,
        SubAgentStatus::Failed,
        "unresolvable affinity must fail the sequence agent, got {:?}",
        agent.status
    );
    assert_eq!(
        agent.metadata.get("base_version").map(String::as_str),
        Some("0"),
        "sequence capture must stamp base_version BEFORE locality fails; got metadata {:?}",
        agent.metadata
    );
    assert!(!result.success, "capture-ordering run must fail overall");
    // NOTE: the frozen `duration_ms: 0` on this arm (vs parallel's
    // wave-elapsed bulk pre-flight) is NOT asserted here: `execute()`
    // overwrites `duration_ms` with its own elapsed measurement
    // before returning, so the divergence is unobservable at this
    // boundary. It remains a code-level frozen row of the seam.
}

// ── Gap pin (c): shared-state key divergence (#958 plan §3) ───────
//
// Frozen absorb tails write DIFFERENT shared-state keys: parallel
// stamps `agent_{id}_complete = true` unconditionally (success AND
// failure); sequence stamps `agent_{id}_result = <text>` only when
// the agent produced text. A "harmonized" absorb that picked one key
// would silently break downstream consumers of the other. Success
// arms run one text turn each; failure arms run a fatal SSE error
// turn (agent ends Failed, no text) to pin the failure-side half:
// parallel still stamps `_complete`, sequence stamps neither key.

/// SSE turn that dies in a fatal provider `error` event instead of
/// `message_stop` (same idiom as
/// `promise_guard_flush_tests::sse_fatal_error_turn`): the query loop
/// surfaces a terminal error, so the agent ends Failed through the
/// absorb Err arm with no text.
fn sse_fatal_error_turn() -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(
        r#"{"type":"error","error":{"type":"api_error","message":"stream exploded"}}"#,
    ));
    out
}

async fn sse_executor(bodies: Vec<String>, sessions: std::path::PathBuf) -> TeamExecutor {
    let base_url = spawn_sse_server(bodies);
    let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: Some(base_url),
        api_path: None,
    }));
    let cwd = sessions.parent().unwrap().to_path_buf();
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.sessions_dir = Some(sessions);
    TeamExecutor::new(api_client, vec![], cwd, "test-model".to_string(), kit)
        .with_node_capability_pool(vec![])
}

#[tokio::test]
async fn shared_state_keys_diverge_per_mode() {
    // Parallel: `_complete` = true always; `_result` never written.
    {
        let dir = tempfile::tempdir().unwrap();
        let executor =
            sse_executor(vec![sse_text_turn("par done")], dir.path().join("sessions")).await;
        let mut team = executor
            .create_team(
                "par keys".to_string(),
                TeamConfig {
                    mode: TeamMode::Parallel,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "task"))
            .await
            .unwrap();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
                .await
                .expect("parallel key run must finish (no hang)");
        assert!(
            result.success,
            "parallel key run must succeed: {:?}",
            result.error
        );
        assert_eq!(
            result.team.shared_state.get("agent_a1_complete"),
            Some(&serde_json::json!(true)),
            "parallel absorb must stamp agent_a1_complete=true"
        );
        assert!(
            result.team.shared_state.get("agent_a1_result").is_none(),
            "parallel absorb must NOT write agent_a1_result"
        );
    }
    // Sequence: `_result` = text; `_complete` never written.
    {
        let dir = tempfile::tempdir().unwrap();
        let executor =
            sse_executor(vec![sse_text_turn("seq done")], dir.path().join("sessions")).await;
        let mut team = executor
            .create_team(
                "seq keys".to_string(),
                TeamConfig {
                    mode: TeamMode::Sequence,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "task"))
            .await
            .unwrap();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
                .await
                .expect("sequence key run must finish (no hang)");
        assert!(
            result.success,
            "sequence key run must succeed: {:?}",
            result.error
        );
        assert_eq!(
            result.team.shared_state.get("agent_a1_result"),
            Some(&serde_json::json!("seq done")),
            "sequence absorb must stamp agent_a1_result with the agent text"
        );
        assert!(
            result.team.shared_state.get("agent_a1_complete").is_none(),
            "sequence absorb must NOT write agent_a1_complete"
        );
    }
    // Parallel FAILURE arm: `_complete` is stamped even on failure
    // (unconditional absorb tail); `_result` still never written.
    // Several error bodies are queued so a bounded internal retry
    // still lands on an error turn, never the exhausted-queue text.
    {
        let dir = tempfile::tempdir().unwrap();
        let executor = sse_executor(
            vec![
                sse_fatal_error_turn(),
                sse_fatal_error_turn(),
                sse_fatal_error_turn(),
                sse_fatal_error_turn(),
            ],
            dir.path().join("sessions"),
        )
        .await;
        let mut team = executor
            .create_team(
                "par keys fail".to_string(),
                TeamConfig {
                    mode: TeamMode::Parallel,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "task"))
            .await
            .unwrap();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
                .await
                .expect("parallel failing key run must finish (no hang)");
        assert!(
            !result.success,
            "parallel failing key run must fail overall"
        );
        let agent = result.team.get_agent("a1").expect("a1 present");
        assert_eq!(
            agent.status,
            SubAgentStatus::Failed,
            "parallel failing agent must end Failed (absorb Err arm ran), got {:?}",
            agent.status
        );
        assert_eq!(
            result.team.shared_state.get("agent_a1_complete"),
            Some(&serde_json::json!(true)),
            "parallel absorb must stamp agent_a1_complete=true EVEN ON FAILURE"
        );
        assert!(
            result.team.shared_state.get("agent_a1_result").is_none(),
            "parallel absorb must NOT write agent_a1_result on failure either"
        );
    }
    // Sequence FAILURE arm: no text ⇒ `_result` absent AND
    // `_complete` absent (sequence never writes that key).
    {
        let dir = tempfile::tempdir().unwrap();
        let executor = sse_executor(
            vec![
                sse_fatal_error_turn(),
                sse_fatal_error_turn(),
                sse_fatal_error_turn(),
                sse_fatal_error_turn(),
            ],
            dir.path().join("sessions"),
        )
        .await;
        let mut team = executor
            .create_team(
                "seq keys fail".to_string(),
                TeamConfig {
                    mode: TeamMode::Sequence,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "task"))
            .await
            .unwrap();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(60), executor.execute(team))
                .await
                .expect("sequence failing key run must finish (no hang)");
        assert!(
            !result.success,
            "sequence failing key run must fail overall"
        );
        let agent = result.team.get_agent("a1").expect("a1 present");
        assert_eq!(
            agent.status,
            SubAgentStatus::Failed,
            "sequence failing agent must end Failed (absorb Err arm ran), got {:?}",
            agent.status
        );
        assert!(
            result.team.shared_state.get("agent_a1_result").is_none(),
            "sequence absorb must NOT write agent_a1_result when the agent produced no text"
        );
        assert!(
            result.team.shared_state.get("agent_a1_complete").is_none(),
            "sequence absorb must NOT write agent_a1_complete on failure either"
        );
    }
}

// ── #1332: worktree-scoped permission bridge at the dispatch seam ────────

/// A headless kit carrying a headless bridge whose startup-stamped knob is
/// `auto_grant`. Mirrors `build_team_permission_bridge` at startup.
fn kit_with_auto_grant_knob(
    auto_grant: bool,
    sessions_root: &Path,
) -> crate::engine::kit::HeadlessEngineKit {
    use crate::permissions::manager::{PermissionManager, ToolPermissionContext};
    let mut bridge = crate::permissions::PermissionBridge::headless(
        Arc::new(tokio::sync::RwLock::new(PermissionManager::new(
            ToolPermissionContext::default(),
        ))),
        Arc::new(std::sync::RwLock::new(vec![])),
        Arc::new(std::sync::RwLock::new(vec![])),
    );
    bridge.auto_grant_worktree_root = auto_grant;
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    // Hermetic like the older tests in this file: never fall back to the
    // real state root if dispatch ever persists a session.
    kit.sessions_dir = Some(sessions_root.join("sessions"));
    kit.permission = Some(bridge);
    kit
}

fn scope_preamble(cwd: PathBuf, is_isolated: bool) -> TeamModePreamble {
    TeamModePreamble {
        shared_state: Arc::new(RwLock::new(crate::engine::team::types::SharedState::new())),
        team_id: "scope-team".to_string(),
        cwd,
        team_policy: crate::engine::team::policy::TeamPolicy::default(),
        is_isolated,
        target_branch: None,
        base_ref: None,
        git_author: None,
        merge_strategy: crate::config::GitMergeStrategy::default(),
    }
}

fn scope_dispatch_request<'a>(agent_id: &'a str, prompt: String) -> DispatchRequest<'a> {
    DispatchRequest {
        agent_id,
        prompt,
        remote_target: Some(None),
        node_pool: &[],
        catalog: None,
        team_task: None,
        capture_and_start: false,
        remote_cwd_is_team_cwd: false,
        stamp_dag_node: false,
        agent_snapshot: None,
    }
}

fn expect_dispatched(res: Result<SpawnDispatch, DispatchFailure>) -> SpawnDispatch {
    match res {
        Ok(spawn) => spawn,
        Err(DispatchFailure::Locality { msg }) => panic!("dispatch failed (locality): {msg}"),
        Err(DispatchFailure::Worktree { msg }) => panic!("dispatch failed (worktree): {msg}"),
    }
}

/// BLOCKING-2 (#1332): the dispatch seam itself must scope the spawned kit.
/// Cutting the `scope_bridge_to_worktree` block in `dispatch_agent` makes
/// this test fail (`worktree_root` stays `None`), so the scoping is wired
/// through real dispatch — not just through the pure helpers.
#[tokio::test]
async fn dispatch_scopes_worktree_agent_kit_to_its_own_worktree() {
    let (_repo_dir, repo) = init_chain_repo().await;
    let executor = TeamExecutor::new(
        make_api_client(),
        vec![],
        repo.clone(),
        "test-model".to_string(),
        kit_with_auto_grant_knob(true, &repo),
    )
    .with_node_capability_pool(vec![]);
    let pre = scope_preamble(repo.clone(), true);
    let mut agent = SubAgent::new("a1", "Task 1");
    let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    let budget = TeamBudgetGuard::new(&TeamBudget::default());

    let spawn = executor
        .dispatch_agent(
            &pre,
            Some(&mut agent),
            scope_dispatch_request("a1", "Task 1".to_string()),
            "test-project".to_string(),
            abort_rx,
            &budget,
            None,
        )
        .await;
    let spawn = expect_dispatched(spawn);

    let root = crate::platform::canonical::canonicalize(&spawn.cwd).expect("worktree cwd exists");
    assert_ne!(
        root,
        crate::platform::canonical::canonicalize(&repo).unwrap(),
        "isolated dispatch must create the agent's own worktree"
    );
    let bridge = spawn
        .kit
        .permission
        .as_ref()
        .expect("headless kit keeps its permission bridge");
    assert_eq!(
        bridge.worktree_root.as_deref(),
        Some(root.as_path()),
        "dispatch_agent must scope the spawned kit to the agent's worktree"
    );
    // Per-agent kit only: the executor's base kit stays unscoped, so siblings
    // and later dispatches never inherit the grant.
    assert!(
        executor
            .kit
            .permission
            .as_ref()
            .unwrap()
            .worktree_root
            .is_none(),
        "the executor's base kit must never be mutated by dispatch"
    );
}

/// The knob and the cwd rule gate the dispatch scope: a shared-checkout
/// agent (cwd == launch cwd) and a kit whose knob is off both dispatch with
/// an unscoped kit.
#[tokio::test]
async fn dispatch_leaves_non_worktree_and_knob_off_agents_unscoped() {
    let (_repo_dir, repo) = init_chain_repo().await;
    let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    let budget = TeamBudgetGuard::new(&TeamBudget::default());

    // Knob on, but the agent shares the launch checkout (not isolated).
    let executor = TeamExecutor::new(
        make_api_client(),
        vec![],
        repo.clone(),
        "test-model".to_string(),
        kit_with_auto_grant_knob(true, &repo),
    )
    .with_node_capability_pool(vec![]);
    let pre = scope_preamble(repo.clone(), false);
    let mut agent = SubAgent::new("a1", "Task 1");
    let spawn = executor
        .dispatch_agent(
            &pre,
            Some(&mut agent),
            scope_dispatch_request("a1", "Task 1".to_string()),
            "test-project".to_string(),
            abort_rx.clone(),
            &budget,
            None,
        )
        .await;
    let spawn = expect_dispatched(spawn);
    assert_eq!(
        spawn.cwd, repo,
        "shared-checkout agent runs at the launch cwd"
    );
    assert!(
        spawn
            .kit
            .permission
            .as_ref()
            .unwrap()
            .worktree_root
            .is_none(),
        "a shared-checkout agent must stay unscoped"
    );

    // Knob off (the default), even in an isolated worktree.
    let executor = TeamExecutor::new(
        make_api_client(),
        vec![],
        repo.clone(),
        "test-model".to_string(),
        kit_with_auto_grant_knob(false, &repo),
    )
    .with_node_capability_pool(vec![]);
    let pre = scope_preamble(repo.clone(), true);
    let mut agent = SubAgent::new("a1", "Task 1");
    let spawn = executor
        .dispatch_agent(
            &pre,
            Some(&mut agent),
            scope_dispatch_request("a1", "Task 1".to_string()),
            "test-project".to_string(),
            abort_rx,
            &budget,
            None,
        )
        .await;
    let spawn = expect_dispatched(spawn);
    assert_ne!(
        spawn.cwd, repo,
        "isolated dispatch runs in its own worktree"
    );
    assert!(
        spawn
            .kit
            .permission
            .as_ref()
            .unwrap()
            .worktree_root
            .is_none(),
        "teams.auto_grant_worktree_root=false must never scope a kit"
    );
}

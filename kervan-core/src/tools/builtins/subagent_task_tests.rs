use super::*;
use crate::engine::query_engine::NoopProgressSender;
use crate::tools::builtins::FileReadTool;
use std::sync::Mutex as StdMutex;
use tempfile::TempDir;

fn decode_patch(data: &Value) -> String {
    let encoded = data["worktree_patch"].as_str().expect("patch key");
    String::from_utf8(BASE64.decode(encoded).expect("valid base64 patch")).expect("utf-8 patch")
}

struct StubRunner {
    seen: StdMutex<Option<SubagentRunSpec>>,
    result: AgentResult,
}

#[async_trait]
impl SubagentRunner for StubRunner {
    async fn run(
        &self,
        spec: SubagentRunSpec,
        _abort_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult, TeamError> {
        *self.seen.lock().unwrap() = Some(spec);
        Ok(self.result.clone())
    }
}

fn stub_tool(_dir: &TempDir, result: AgentResult) -> (SubagentTaskTool, Arc<StubRunner>) {
    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result,
    });
    (SubagentTaskTool::with_runner(runner.clone(), None), runner)
}

fn request_input() -> Value {
    serde_json::json!({
        "agent_id": "agent-1",
        "prompt": "build the widget",
        "model": "test-model",
        // Caller's absolute path: must never become the remote cwd.
        "cwd": "/caller-machine/home/proj",
        "session_id": "team-1-agent-1",
        "team_id": "team-1",
    })
}

#[tokio::test]
async fn test_sandbox_confinement_and_honest_spend() {
    let sandbox = TempDir::new().unwrap();
    let mut result = AgentResult::success("agent-1", "widget built".to_string());
    result.usage = Some(crate::engine::team::policy::AgentUsage {
        input_tokens: 100,
        output_tokens: 20,
        cache_creation_tokens: None,
        cache_read_tokens: None,
    });
    result.cost_usd = 0.031;

    let (tool, runner) = stub_tool(&sandbox, result);
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let out = tool
        .call(request_input(), &ctx, &NoopProgressSender)
        .await
        .unwrap();

    assert!(!out.is_error);
    assert_eq!(out.data["output"], "widget built");
    assert_eq!(out.data["input_tokens"], 100);
    assert_eq!(out.data["output_tokens"], 20);
    assert_eq!(out.data["cost_usd"], 0.031);

    let seen = runner.seen.lock().unwrap().clone().expect("runner invoked");
    assert_eq!(seen.prompt, "build the widget");
    // Cwd semantics: execution under the sandbox base, never the caller path.
    assert!(
        seen.cwd.starts_with(sandbox.path()),
        "execution dir {:?} must be inside the sandbox {:?}",
        seen.cwd,
        sandbox.path()
    );
    assert_ne!(seen.cwd, PathBuf::from("/caller-machine/home/proj"));
}

#[tokio::test]
async fn test_missing_sandbox_refuses_loudly() {
    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result: AgentResult::success("agent-1", "x".to_string()),
    });
    let tool = SubagentTaskTool::with_runner(runner, None);
    let ctx = ToolContext::default(); // empty cwd = no sandbox
    let err = tool
        .call(request_input(), &ctx, &NoopProgressSender)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no sandbox base"));
}

#[tokio::test]
async fn test_worktree_isolated_run_uses_local_clone() {
    let tmp = TempDir::new().unwrap();
    let repo_root = tmp.path().join("project-alpha");
    std::fs::create_dir_all(&repo_root).unwrap();
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.email=t@local",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-qm",
            "init",
        ],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo_root)
            .status()
            .expect("git available");
        assert!(status.success());
    }

    let registry = Arc::new(ProjectRegistry::new_with_path(
        tmp.path().join("projects.json"),
    ));
    registry
        .register(repo_root.to_string_lossy().to_string(), "alpha".to_string())
        .await
        .unwrap();

    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result: AgentResult::success("agent-1", "done".to_string()),
    });
    let tool = SubagentTaskTool::with_runner(runner.clone(), Some(Arc::clone(&registry)));

    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let input = serde_json::json!({
        "agent_id": "agent-iso",
        "prompt": "isolated work",
        "model": "test-model",
        "project_slug": "project-alpha",
        "isolate_worktrees": true,
    });
    let out = tool.call(input, &ctx, &NoopProgressSender).await.unwrap();
    assert!(!out.is_error);
    assert!(out.data["worktree_branch"]
        .as_str()
        .unwrap()
        .starts_with("kervan/worktree/"));

    let seen = runner.seen.lock().unwrap().clone().expect("runner invoked");
    assert!(seen
        .cwd
        .starts_with(repo_root.join(".kervan").join("worktrees")));
    // The worker captures a patch and cleans up the peer worktree after a
    // successful run (#1442); clean runs return an empty patch contract key.
    assert_eq!(out.data["worktree_patch"], "");
    assert!(
        !seen.cwd.exists(),
        "peer worktree is cleaned up after successful patch capture"
    );
}

#[tokio::test]
async fn test_worktree_isolated_without_local_clone_fails_loudly() {
    let tmp = TempDir::new().unwrap();
    let registry = Arc::new(ProjectRegistry::new_with_path(
        tmp.path().join("projects.json"),
    ));
    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result: AgentResult::success("agent-1", "x".to_string()),
    });
    let tool = SubagentTaskTool::with_runner(runner, Some(registry));
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let input = serde_json::json!({
        "agent_id": "agent-iso",
        "prompt": "isolated work",
        "model": "test-model",
        "project_slug": "ghost-project",
        "isolate_worktrees": true,
    });
    let err = tool
        .call(input, &ctx, &NoopProgressSender)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no local git checkout"));
}

#[tokio::test]
async fn test_subagent_task_prompt_verbatim() {
    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result: AgentResult::success("agent-1", "ok".to_string()),
    });
    let tool = SubagentTaskTool::with_runner(runner.clone(), None);
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let input = serde_json::json!({
        "agent_id": "agent-v",
        "prompt": "port 8080, checksum abcdef123456, ordered steps 1..3",
        "task": "short headline",
        "model": "test-model",
    });
    let out = tool.call(input, &ctx, &NoopProgressSender).await.unwrap();
    assert!(!out.is_error);
    let seen = runner.seen.lock().unwrap().clone().unwrap();
    assert_eq!(
        seen.prompt,
        "port 8080, checksum abcdef123456, ordered steps 1..3"
    );
    assert_eq!(seen.team_task, Some("short headline".to_string()));
}

#[tokio::test]
async fn test_subagent_task_fallback_to_task_headline() {
    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result: AgentResult::success("agent-1", "ok".to_string()),
    });
    let tool = SubagentTaskTool::with_runner(runner.clone(), None);
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let input = serde_json::json!({
        "agent_id": "agent-fallback",
        "task": "fallback headline instruction",
        "model": "test-model",
    });
    let out = tool.call(input, &ctx, &NoopProgressSender).await.unwrap();
    assert!(!out.is_error);
    let seen = runner.seen.lock().unwrap().clone().unwrap();
    assert_eq!(seen.prompt, "fallback headline instruction");
}

#[tokio::test]
async fn test_subagent_task_missing_both_prompt_and_task_fails() {
    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result: AgentResult::success("agent-1", "ok".to_string()),
    });
    let tool = SubagentTaskTool::with_runner(runner, None);
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let input = serde_json::json!({
        "agent_id": "agent-empty",
        "model": "test-model",
    });
    let err = tool
        .call(input, &ctx, &NoopProgressSender)
        .await
        .unwrap_err();
    assert!(err
        .to_string()
        .contains("missing 'prompt', 'task', and 'team_task'"));
}

/// Post-#219 alignment: the input schema must EXPOSE the deliverables
/// contract (schema is the discoverability surface; the parser already
/// carried the field). Pin both the field and its relative-path semantics.
#[test]
fn schema_exposes_deliverables_contract() {
    let schema = SubagentTaskTool::with_runner(
        Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("a", "x".to_string()),
        }),
        None,
    )
    .input_schema();
    let props = schema.properties.expect("schema must declare properties");
    let deliverables = props
        .get("deliverables")
        .expect("subagent_task schema must expose 'deliverables'");
    assert_eq!(
        deliverables["type"], "array",
        "deliverables is a list of relative paths"
    );
    let desc = deliverables["description"].as_str().unwrap_or_default();
    assert!(
        desc.contains("RELATIVE"),
        "paths are execution-dir relative"
    );
    assert!(
        desc.contains("no publication"),
        "empty/missing list must keep meaning no publication"
    );
    // The manifest shape the response returns must stay documented.
    assert!(desc.contains("{path, urn, sha256}"));
}

/// Issue #160 item 5: the caller's explicitly declared `deliverables`
/// list is echoed into the result data so the sandbox worker can publish
/// those files into the node's CAS store; an empty list stays absent.
#[tokio::test]
async fn test_subagent_task_echoes_deliverables_list() {
    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result: AgentResult::success("agent-1", "files built".to_string()),
    });
    let tool = SubagentTaskTool::with_runner(runner, None);
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };

    let with_list = serde_json::json!({
        "agent_id": "agent-d",
        "prompt": "produce artifacts",
        "model": "test-model",
        "deliverables": ["out/a.md", "b.bin", 42, ""],
    });
    let out = tool
        .call(with_list, &ctx, &NoopProgressSender)
        .await
        .unwrap();
    assert_eq!(
        out.data["deliverables"],
        serde_json::json!(["out/a.md", "b.bin"]),
        "echo keeps the requested string paths, skipping non-strings"
    );

    let without_list = serde_json::json!({
        "agent_id": "agent-d",
        "prompt": "produce artifacts",
        "model": "test-model",
    });
    let out = tool
        .call(without_list, &ctx, &NoopProgressSender)
        .await
        .unwrap();
    assert!(
        out.data.get("deliverables").is_none(),
        "missing list = no publication signal"
    );
}

#[tokio::test]
async fn test_subagent_task_propagates_tool_policy_and_locality() {
    let runner = Arc::new(StubRunner {
        seen: StdMutex::new(None),
        result: AgentResult::success("agent-1", "ok".to_string()),
    });
    let tool = SubagentTaskTool::with_runner(runner.clone(), None);
    let sandbox = TempDir::new().unwrap();
    let remote_locality = ExecutionLocality::Remote {
        node_urn: "urn:kervan:node:worker-1".to_string(),
        node_alias: "worker-1".to_string(),
        owner_pubkey_hex: "deadbeef".to_string(),
    };
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        locality: remote_locality.clone(),
        caller_node_urn: Some("urn:kervan:node:caller-1".to_string()),
        ..Default::default()
    };
    let input = serde_json::json!({
        "agent_id": "agent-policy",
        "prompt": "run restricted",
        "model": "test-model",
        "allowed_tools": ["FileRead", "Grep"],
        "denied_tools": ["Shell"],
    });
    let out = tool.call(input, &ctx, &NoopProgressSender).await.unwrap();
    assert!(!out.is_error);

    let seen = runner.seen.lock().unwrap().clone().expect("runner invoked");
    assert!(seen.allowed_tools.contains("FileRead"));
    assert!(seen.allowed_tools.contains("Grep"));
    assert_eq!(seen.allowed_tools.len(), 2);
    assert!(seen.denied_tools.contains("Shell"));
    assert_eq!(seen.denied_tools.len(), 1);
    assert_eq!(seen.locality, remote_locality);
    assert_eq!(
        seen.caller_node_urn.as_deref(),
        Some("urn:kervan:node:caller-1")
    );
}

#[test]
fn test_sandbox_kit_for_cwd_strips_host_wide_grants() {
    let sandbox = TempDir::new().unwrap();
    let host_state = TempDir::new().unwrap();
    let host_temp = TempDir::new().unwrap();
    let manager = Arc::new(tokio::sync::RwLock::new(
        crate::permissions::manager::PermissionManager::new(
            crate::permissions::manager::ToolPermissionContext::default(),
        ),
    ));
    let host_read = Arc::new(std::sync::RwLock::new(vec![
        host_state.path().to_path_buf(),
        host_temp.path().to_path_buf(),
    ]));
    let host_write = Arc::new(std::sync::RwLock::new(vec![
        host_state.path().to_path_buf(),
        host_temp.path().to_path_buf(),
    ]));
    let mut kit = HeadlessEngineKit::for_test();
    kit.permission = Some(crate::permissions::PermissionBridge::headless(
        manager,
        host_read.clone(),
        host_write.clone(),
    ));

    let scoped = sandbox_kit_for_cwd(
        &kit,
        sandbox.path(),
        crate::engine::trust::TrustScopeStatus::Unchecked,
    );
    let scoped_bridge = scoped.permission.expect("scoped bridge present");
    let expected_cwd = crate::platform::canonical::canonicalize_existing_prefix(sandbox.path());

    let scoped_read = scoped_bridge.granted_dirs.read().unwrap().clone();
    let scoped_write = scoped_bridge.granted_write_dirs.read().unwrap().clone();
    assert_eq!(scoped_read, vec![expected_cwd.clone()]);
    assert_eq!(scoped_write, vec![expected_cwd.clone()]);
    assert_eq!(scoped_bridge.worktree_root, Some(expected_cwd));
    assert!(!scoped_bridge.interactive);

    // Original host-wide grants must remain untouched.
    assert_eq!(host_read.read().unwrap().len(), 2);
    assert_eq!(host_write.read().unwrap().len(), 2);
}

#[test]
fn test_sandbox_kit_for_cwd_empty_or_missing_cwd_grants_nothing() {
    // Fail closed: an empty grant entry would match every path
    // (`Path::starts_with("")` is always true), so an unusable cwd
    // must yield empty cells and no worktree root.
    let mut kit = HeadlessEngineKit::for_test();
    kit.permission = Some(crate::permissions::PermissionBridge::headless(
        Arc::new(tokio::sync::RwLock::new(
            crate::permissions::manager::PermissionManager::new(
                crate::permissions::manager::ToolPermissionContext::default(),
            ),
        )),
        Arc::new(std::sync::RwLock::new(vec![PathBuf::from("/host")])),
        Arc::new(std::sync::RwLock::new(vec![PathBuf::from("/host")])),
    ));
    let missing = TempDir::new().unwrap();
    let missing_path = missing.path().join("does-not-exist");
    let file_cwd = TempDir::new().unwrap();
    let file_path = file_cwd.path().join("a-file");
    std::fs::write(&file_path, "x").unwrap();

    for bad in [
        std::path::Path::new(""),
        missing_path.as_path(),
        file_path.as_path(),
    ] {
        let scoped =
            sandbox_kit_for_cwd(&kit, bad, crate::engine::trust::TrustScopeStatus::Unchecked);
        let bridge = scoped.permission.expect("scoped bridge present");
        assert!(
            bridge.granted_dirs.read().unwrap().is_empty(),
            "unusable cwd {bad:?} must grant no read dirs"
        );
        assert!(
            bridge.granted_write_dirs.read().unwrap().is_empty(),
            "unusable cwd {bad:?} must grant no write dirs"
        );
        assert_eq!(bridge.worktree_root, None, "cwd {bad:?}");
    }
}

#[test]
fn test_agent_policy_for_spec_carries_tool_lists_and_defaults() {
    let spec = SubagentRunSpec {
        agent_id: "a1".to_string(),
        prompt: "p".to_string(),
        role: None,
        team_task: None,
        model: "m".to_string(),
        cwd: PathBuf::from("/tmp"),
        session_id: None,
        team_id: None,
        max_turns: 7,
        max_cost_usd: Some(1.5),
        max_tokens: Some(99),
        timeout_secs: None,
        allowed_tools: ["FileRead".to_string()].into_iter().collect(),
        denied_tools: ["Shell".to_string()].into_iter().collect(),
        locality: ExecutionLocality::Local,
        caller_node_urn: None,
        trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
    };
    let policy = agent_policy_for_spec(&spec);
    assert!(policy.allowed_tools.contains("FileRead"));
    assert!(policy.denied_tools.contains("Shell"));
    assert_eq!(policy.max_turns, 7);
    assert_eq!(policy.max_cost_usd, Some(1.5));
    assert_eq!(policy.max_tokens, Some(99));
    assert_eq!(policy.timeout_secs, default_remote_timeout_secs());
    // The spec keeps its lists (policy construction must not consume it).
    assert!(spec.allowed_tools.contains("FileRead"));
}

#[tokio::test]
async fn test_scoped_tools_deny_file_read_outside_exec_dir() {
    let exec_dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    std::fs::write(exec_dir.path().join("inside.txt"), "inside-content").unwrap();
    std::fs::write(outside.path().join("secret.txt"), "outside-secret").unwrap();
    let outside_canonical =
        crate::platform::canonical::canonicalize_existing_prefix(outside.path());

    // Host-wide tool: the daemon-wide grant cell admits the outside dir.
    let host_cell: crate::permissions::GrantedSearchDirs =
        Arc::new(std::sync::RwLock::new(vec![outside_canonical]));
    let host_read: Arc<dyn Tool> = Arc::new(FileReadTool::new(vec![]).with_granted_dirs(host_cell));
    let other: Arc<dyn Tool> = Arc::new(crate::tools::builtins::TodoWriteTool::new());
    let tools = vec![Arc::clone(&host_read), Arc::clone(&other)];

    let ctx = ToolContext {
        cwd: exec_dir.path().to_path_buf(),
        ..Default::default()
    };
    // Control: the unscoped host tool DOES read outside its cwd.
    let control = host_read
        .call(
            serde_json::json!({ "file_path": outside.path().join("secret.txt") }),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .expect("host-granted FileRead reads outside cwd (control)");
    assert_eq!(control.data["content"], "outside-secret");

    let scoped = scoped_tools_for_cwd(&tools, exec_dir.path());
    // Non-boundary tools keep their identity; boundary tools are rebuilt.
    assert!(Arc::ptr_eq(&scoped[1], &other));
    assert!(!Arc::ptr_eq(&scoped[0], &host_read));
    let scoped_read = scoped
        .iter()
        .find(|t| t.name() == "FileRead")
        .expect("scoped FileRead present");

    let denied = scoped_read
        .call(
            serde_json::json!({ "file_path": outside.path().join("secret.txt") }),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .expect_err("scoped FileRead must deny outside exec_dir");
    assert!(
        denied
            .to_string()
            .contains("outside the allowed working directories"),
        "denial must name the boundary: {denied}"
    );

    let allowed = scoped_read
        .call(
            serde_json::json!({ "file_path": exec_dir.path().join("inside.txt") }),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .expect("scoped FileRead still reads inside exec_dir");
    assert_eq!(allowed.data["content"], "inside-content");
}

/// Minimal Anthropic SSE bodies for the run-level cut-wire test below.
fn sse_frame(payload: &str) -> String {
    format!("data: {payload}\n\n")
}

fn sse_text_turn(text: &str) -> String {
    let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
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

fn sse_file_read_turn(file_path: &str) -> String {
    let input_json =
        serde_json::to_string(&serde_json::json!({ "file_path": file_path })).expect("input json");
    let delta = serde_json::to_string(&input_json).expect("delta json");
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","name":"FileRead","id":"tu1"}}"#,
    ));
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"input_json_delta","partial_json":{delta}}}}}"#
    )));
    out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
    out.push_str(&sse_frame(
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
    out
}

/// Local SSE server that captures every request body and answers from a
/// scripted queue (text turn once exhausted). Returns base URL + captures.
fn spawn_capturing_sse_server(bodies: Vec<String>) -> (String, Arc<StdMutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let queue: Arc<StdMutex<std::collections::VecDeque<String>>> =
        Arc::new(StdMutex::new(bodies.into_iter().collect()));
    let captured: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    let captured_worker = Arc::clone(&captured);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf);
                        if let Some(hdr_end) = text.find("\r\n\r\n") {
                            let len = text[..hdr_end]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if buf.len() >= hdr_end + 4 + len {
                                break;
                            }
                        }
                    }
                }
            }
            captured_worker
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf).into_owned());
            let body = queue
                .lock()
                .unwrap()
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
    (format!("http://{addr}"), captured)
}

/// Cut-wire test for the BLOCKING-1 fix: a remote-style run through
/// `ExecutorSubagentRunner::run` must scope FileRead to the exec dir
/// even on the permission-Allow (bypass) fast path, where the executor
/// never consults bridge grants. Removing the `scoped_tools_for_cwd`
/// call in `run` lets the host-granted FileRead return the outside
/// secret into the next request and fails this test.
#[tokio::test]
async fn test_remote_run_scopes_file_read_to_exec_dir_on_allow_path() {
    let home = TempDir::new().unwrap();
    let _home_env = crate::brand_home::test_env::HomeEnv::new(Some(home.path()), None);
    let exec_dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let secret_path = outside.path().join("secret.txt");
    std::fs::write(&secret_path, "TOP-SECRET-OUTSIDE").unwrap();
    let outside_canonical =
        crate::platform::canonical::canonicalize_existing_prefix(outside.path());

    let (base_url, captured) = spawn_capturing_sse_server(vec![
        sse_file_read_turn(&secret_path.to_string_lossy()),
        sse_text_turn("Done."),
    ]);

    let perm_ctx = crate::permissions::manager::ToolPermissionContext {
        mode: crate::permissions::manager::PermissionMode::BypassPermissions,
        ..Default::default()
    };
    let manager = Arc::new(tokio::sync::RwLock::new(
        crate::permissions::manager::PermissionManager::new(perm_ctx),
    ));
    let host_read_cell: crate::permissions::GrantedSearchDirs =
        Arc::new(std::sync::RwLock::new(vec![outside_canonical.clone()]));
    let host_write_cell: crate::permissions::GrantedWriteDirs =
        Arc::new(std::sync::RwLock::new(vec![outside_canonical]));
    let mut kit = HeadlessEngineKit::for_test();
    kit.api_timeout_secs = Some(30);
    kit.permission = Some(crate::permissions::PermissionBridge::headless(
        manager,
        Arc::clone(&host_read_cell),
        host_write_cell,
    ));
    let api_client = Arc::new(crate::api::unified::UnifiedClient::new_anthropic(
        crate::api::protocol::ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some(base_url),
            api_path: None,
        },
    ));
    let runner = ExecutorSubagentRunner {
        api_client,
        kit,
        tools: vec![
            Arc::new(FileReadTool::new(vec![]).with_granted_dirs(host_read_cell)) as Arc<dyn Tool>,
        ],
    };
    let spec = SubagentRunSpec {
        agent_id: "remote-1".to_string(),
        prompt: "read the secret file".to_string(),
        role: None,
        team_task: None,
        model: "test-model".to_string(),
        cwd: exec_dir.path().to_path_buf(),
        session_id: Some("remote-scoped-session".to_string()),
        team_id: None,
        max_turns: 4,
        max_cost_usd: None,
        max_tokens: None,
        timeout_secs: Some(60),
        allowed_tools: HashSet::new(),
        denied_tools: HashSet::new(),
        locality: ExecutionLocality::Remote {
            node_urn: "urn:kervan:node:caller-1".to_string(),
            node_alias: "caller-1".to_string(),
            owner_pubkey_hex: "cafe01".to_string(),
        },
        caller_node_urn: Some("urn:kervan:node:caller-1".to_string()),
        trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
    };
    let (_abort_tx, abort_rx) = watch::channel(false);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        runner.run(spec, abort_rx),
    )
    .await
    .expect("remote-style run must terminate")
    .expect("remote-style run must complete");
    assert!(result.success, "scripted run should succeed: {result:?}");

    let bodies = captured.lock().unwrap().join("\n");
    assert!(
        bodies.contains("outside the allowed working directories"),
        "tool-level boundary denial must ride the next request"
    );
    assert!(
        !bodies.contains("TOP-SECRET-OUTSIDE"),
        "outside secret must never reach the model in a scoped remote run"
    );
}

// ── #1442: isolated remote worktree return contract ─────────────────────────

/// Runner that performs a scripted filesystem edit inside its execution dir.
struct EditingRunner {
    seen: StdMutex<Option<SubagentRunSpec>>,
    edit: Option<(String, String)>,
    copy_from: Option<String>,
    succeed: bool,
}

#[async_trait]
impl SubagentRunner for EditingRunner {
    async fn run(
        &self,
        spec: SubagentRunSpec,
        _abort_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult, TeamError> {
        *self.seen.lock().unwrap() = Some(spec.clone());
        if let Some((ref name, ref body)) = self.edit {
            std::fs::write(spec.cwd.join(name), body).expect("scripted edit");
        }
        if let Some(ref src) = self.copy_from {
            let body =
                std::fs::read_to_string(spec.cwd.join(src)).expect("source file in worktree");
            std::fs::write(spec.cwd.join("copied-base.txt"), body).expect("scripted copy");
        }
        if self.succeed {
            Ok(AgentResult::success(&spec.agent_id, "done".to_string()))
        } else {
            Ok(AgentResult::failure(
                &spec.agent_id,
                "run failed".to_string(),
            ))
        }
    }
}

async fn init_slugged_repo(tmp: &TempDir, slug: &str) -> (PathBuf, Arc<ProjectRegistry>) {
    let repo = tmp.path().join(slug);
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec![
            "-c",
            "user.email=t@local",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-qm",
            "init",
        ],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .output()
            .expect("git available");
        assert!(
            out.status.success(),
            "{}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let registry = Arc::new(ProjectRegistry::new_with_path(
        tmp.path().join("projects.json"),
    ));
    registry
        .register(repo.to_string_lossy().to_string(), slug.to_string())
        .await
        .unwrap();
    (repo, registry)
}

fn isolated_input(agent_id: &str, slug: &str, extra: Value) -> Value {
    let mut input = serde_json::json!({
        "agent_id": agent_id,
        "prompt": "edit a file",
        "model": "test-model",
        "project_slug": slug,
        "isolate_worktrees": true,
        "base_ref": "HEAD",
        "target_branch": "main",
    });
    if let Value::Object(map) = extra {
        for (k, v) in map {
            input[k] = v;
        }
    }
    input
}

#[tokio::test]
async fn isolated_remote_run_commits_uncommitted_work_and_returns_patch() {
    let tmp = TempDir::new().unwrap();
    let (repo, registry) = init_slugged_repo(&tmp, "project-alpha").await;
    let runner = Arc::new(EditingRunner {
        seen: StdMutex::new(None),
        edit: Some(("remote-change.txt".into(), "written on peer\n".into())),
        copy_from: None,
        succeed: true,
    });
    let tool = SubagentTaskTool::with_runner(runner.clone(), Some(registry));
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let out = tool
        .call(
            isolated_input("agent-iso", "project-alpha", Value::Null),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .unwrap();

    assert!(!out.is_error, "unexpected error: {}", out.data);
    let patch = decode_patch(&out.data);
    assert!(patch.contains("remote-change.txt"), "patch: {patch}");
    assert!(patch.contains("written on peer"), "patch: {patch}");
    assert!(out.data.get("worktree_retained_reason").is_none());
    let exec_dir = PathBuf::from(out.data["execution_dir"].as_str().unwrap());
    assert!(
        !exec_dir.exists(),
        "peer worktree cleaned up after patch capture"
    );

    // The peer's registered clone must not have the agent's branch left behind.
    let branches = std::process::Command::new("git")
        .args(["branch", "--list", "kervan/worktree/*"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&branches.stdout).trim().is_empty());
}

#[tokio::test]
async fn isolated_remote_run_honors_base_ref_and_rejects_invalid_ref() {
    let tmp = TempDir::new().unwrap();
    let (repo, registry) = init_slugged_repo(&tmp, "project-alpha").await;
    // Create a dedicated base branch with a marker file.
    let out = std::process::Command::new("git")
        .args(["checkout", "-qb", "feature-base"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(out.status.success());
    std::fs::write(repo.join("base-marker.txt"), "from base\n").unwrap();
    let out = std::process::Command::new("git")
        .args(["add", "-A"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(out.status.success());
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@local",
            "commit",
            "-qm",
            "base",
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(out.status.success());

    let runner = Arc::new(EditingRunner {
        seen: StdMutex::new(None),
        edit: None,
        copy_from: Some("base-marker.txt".into()),
        succeed: true,
    });
    let tool = SubagentTaskTool::with_runner(runner.clone(), Some(registry));
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let out = tool
        .call(
            isolated_input(
                "agent-base",
                "project-alpha",
                serde_json::json!({"base_ref": "feature-base"}),
            ),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .unwrap();
    assert!(!out.is_error, "unexpected error: {}", out.data);
    let patch = decode_patch(&out.data);
    assert!(
        patch.contains("from base"),
        "worktree must branch from base_ref so base-marker.txt is present: {patch}"
    );
    let _ = runner;

    let err = tool
        .call(
            isolated_input(
                "agent-bad",
                "project-alpha",
                serde_json::json!({"base_ref": "--exec"}),
            ),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("invalid 'base_ref'"));
}

#[tokio::test]
async fn isolated_remote_run_with_stale_base_ref_fails_loudly() {
    let tmp = TempDir::new().unwrap();
    let (_repo, registry) = init_slugged_repo(&tmp, "project-alpha").await;
    let tool = SubagentTaskTool::with_runner(
        Arc::new(EditingRunner {
            seen: StdMutex::new(None),
            edit: None,
            copy_from: None,
            succeed: true,
        }),
        Some(registry),
    );
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let err = tool
        .call(
            isolated_input(
                "agent-stale",
                "project-alpha",
                serde_json::json!({"base_ref": "missing-ref"}),
            ),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Failed to create worktree"));
}

#[tokio::test]
async fn read_isolated_worktree_base_sha_cleans_up_on_failure() {
    let tmp = TempDir::new().unwrap();
    let (repo, _registry) = init_slugged_repo(&tmp, "project-alpha").await;
    let branch = "kervan/worktree/remote-head-probe";
    let outside = tmp.path().join("outside-wt");
    let add = std::process::Command::new("git")
        .args([
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            &outside.to_string_lossy(),
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    // Point the worktree's HEAD at a missing ref so `git rev-parse HEAD`
    // fails while the worktree stays removable, exercising the #1442 review
    // M2 cleanup path.
    let wt_name = outside.file_name().unwrap().to_string_lossy();
    std::fs::write(
        repo.join(".git")
            .join("worktrees")
            .join(wt_name.as_ref())
            .join("HEAD"),
        "ref: refs/heads/no-such-branch\n",
    )
    .unwrap();
    let err = read_isolated_worktree_base_sha(&repo, &outside, branch)
        .await
        .expect_err("rev-parse on detached worktree must fail");
    assert!(err
        .to_string()
        .contains("Failed to read isolated worktree HEAD"));
    let branches = std::process::Command::new("git")
        .args(["branch", "--list", branch])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&branches.stdout).trim().is_empty(),
        "worktree branch must be cleaned up on HEAD probe failure"
    );
    assert!(!outside.exists(), "worktree directory must be cleaned up");
}

#[tokio::test]
async fn isolated_remote_run_failure_preserves_worktree_with_reason() {
    let tmp = TempDir::new().unwrap();
    let (_repo, registry) = init_slugged_repo(&tmp, "project-alpha").await;
    let tool = SubagentTaskTool::with_runner(
        Arc::new(EditingRunner {
            seen: StdMutex::new(None),
            edit: Some(("partial.txt".into(), "uncommitted work\n".into())),
            copy_from: None,
            succeed: false,
        }),
        Some(registry),
    );
    let sandbox = TempDir::new().unwrap();
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let out = tool
        .call(
            isolated_input("agent-fail", "project-alpha", Value::Null),
            &ctx,
            &NoopProgressSender,
        )
        .await
        .unwrap();
    assert!(out.is_error);
    assert_eq!(out.data["worktree_patch"], "");
    let reason = out.data["worktree_retained_reason"]
        .as_str()
        .expect("reason");
    assert!(reason.contains("preserved"), "reason: {reason}");
    let exec_dir = PathBuf::from(out.data["execution_dir"].as_str().unwrap());
    assert!(
        exec_dir.join("partial.txt").exists(),
        "uncommitted work retained"
    );
}

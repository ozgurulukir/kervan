use super::*;
#[cfg(unix)]
use serde_json::json;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(unix)]
struct NoopProgress;
#[cfg(unix)]
#[async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _id: &str, _data: Value) {}
}

#[cfg(unix)]
fn make_context() -> ToolContext {
    let (tx, rx) = tokio::sync::watch::channel(false);
    std::mem::forget(tx);
    ToolContext {
        cwd: PathBuf::from("/tmp"),
        model: "test".to_string(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: Default::default(),
        caller_node_urn: None,
    }
}
// --- Output cap + process-group regression tests (issue #416) ---

#[cfg(unix)]
#[tokio::test]
async fn test_bash_output_cap_bounds_captured_bytes_and_marks_truncation() {
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    // 300 KB of output, well above the 200 KB default cap but far below
    // the historical 1 MiB unbounded-drain risk.
    let result = tool
        .call(
            json!({"command": "yes spam | head -c 300000", "timeout": 10000}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

    let stdout = result.data.get("stdout").unwrap().as_str().unwrap();
    let cap = BashTool::output_cap_bytes();
    assert!(
        stdout.contains("[output truncated at"),
        "capped output must be marked truncated: len={}",
        stdout.len()
    );
    assert!(
        stdout.len() <= cap + 64,
        "captured stdout must stay near the cap: len={} cap={}",
        stdout.len(),
        cap
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_bash_endless_stream_is_killed_at_cap_not_run_to_timeout() {
    // Regression for issue #416 defect 1: `yes` streams forever. Before
    // the fix the daemon buffered every byte until the command timed
    // out; now the cap kills the child and the call returns promptly.
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(json!({"command": "yes", "timeout": 20000}), &ctx, &progress)
        .await
        .expect("`yes` must be terminated at the output cap, not run to timeout");

    let stdout = result.data.get("stdout").unwrap().as_str().unwrap();
    assert!(stdout.contains("[output truncated at"));
}

/// #443 finding 3: the tree is killed on the FIRST capped stream, not
/// after both readers join. `yes` caps stdout immediately while the
/// backgrounded `sleep` holds the stderr write end open for the full
/// minute — the old post-join kill waited out that minute.
#[cfg(unix)]
#[tokio::test]
async fn test_bash_cap_on_one_stream_kills_before_the_other_closes() {
    let started = std::time::Instant::now();
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(
            json!({"command": "yes & sleep 60", "timeout": 60000}),
            &ctx,
            &progress,
        )
        .await
        .expect("the capped stream must trigger the kill, not the timeout");

    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "must return well before the 60s background sleep dies of old age (took {:?})",
        started.elapsed()
    );
    let stdout = result.data.get("stdout").unwrap().as_str().unwrap();
    assert!(stdout.contains("[output truncated at"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_bash_abort_kills_whole_process_group() {
    // Regression for issue #416 defect 2: the background loop runs in a
    // subshell (a descendant of the bash child). Killing only the direct
    // PID orphans it and the log keeps growing; the group kill must end
    // it too.
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("log");
    let (tx, rx) = tokio::sync::watch::channel(false);
    let ctx = ToolContext {
        cwd: tmp.path().to_path_buf(),
        abort_signal: Arc::new(rx),
        ..make_context()
    };
    let tool = BashTool::new();
    let progress = NoopProgress;
    let command = format!(
        "while true; do echo x >> {}; sleep 0.05; done & echo started; wait",
        log.display()
    );

    let handle = tokio::spawn(async move {
        tool.call(
            json!({"command": command, "timeout": 30000}),
            &ctx,
            &progress,
        )
        .await
    });

    // Wait until the background loop is producing output.
    let mut started = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if tokio::fs::metadata(&log)
            .await
            .map(|m| m.len() > 0)
            .unwrap_or(false)
        {
            started = true;
            break;
        }
    }
    assert!(started, "background loop never started writing");

    tx.send(true).expect("abort receiver alive");
    let result = handle
        .await
        .expect("tool task joins")
        .expect_err("aborted command returns Err");
    assert!(matches!(result, ToolError::Aborted));

    // The loop must be dead: the log stops growing.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let size_a = tokio::fs::metadata(&log).await.unwrap().len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let size_b = tokio::fs::metadata(&log).await.unwrap().len();
    assert_eq!(
        size_a, size_b,
        "background loop survived the abort — process group was not killed"
    );
}

// --- Sandbox integration tests ---

#[test]
fn test_build_command_no_sandbox() {
    let tool = BashTool::new();
    let (program, args) = tool.build_command("echo hello", Path::new("/tmp"));
    #[cfg(windows)]
    {
        assert_eq!(program, "pwsh");
        assert_eq!(
            args,
            vec!["-NoProfile", "-NonInteractive", "-Command", "echo hello"]
        );
    }
    #[cfg(not(windows))]
    {
        assert_eq!(program, "/bin/bash");
        assert_eq!(args, vec!["-c", "echo hello"]);
    }
}

#[test]
fn test_build_command_sandbox_none_backend() {
    let tool = BashTool::with_sandbox(Arc::new(SandboxConfig::default()));
    let (program, args) = tool.build_command("echo hello", Path::new("/tmp"));
    // Default backend is None → direct execution
    #[cfg(windows)]
    {
        assert_eq!(program, "pwsh");
        assert_eq!(
            args,
            vec!["-NoProfile", "-NonInteractive", "-Command", "echo hello"]
        );
    }
    #[cfg(not(windows))]
    {
        assert_eq!(program, "/bin/bash");
        assert_eq!(args, vec!["-c", "echo hello"]);
    }
}

#[test]
fn test_build_command_sandbox_docker() {
    let tool = BashTool::with_sandbox(Arc::new(SandboxConfig {
        backend: crate::infra::sandbox_config::SandboxBackend::Docker {
            image: "kervan-sandbox:latest".into(),
        },
        ..SandboxConfig::default()
    }));
    let (program, args) = tool.build_command("echo hello", Path::new("/tmp"));
    // Docker backend → direct docker execution (no shell wrapping)
    assert_eq!(program, "docker");
    assert!(args.contains(&"run".to_string()));
    assert!(args.contains(&"kervan-sandbox:latest".to_string()));
    // The user command is passed as the last arg to /bin/sh -c inside docker
    assert!(args.contains(&"echo hello".to_string()));
    assert!(args.contains(&"/bin/sh".to_string()));
    assert!(args.contains(&"-c".to_string()));
}

#[test]
fn test_sandbox_prompt_includes_description() {
    let tool_no_sandbox = BashTool::new();
    assert!(!tool_no_sandbox.prompt().contains("sandbox"));

    let tool_with_sandbox = BashTool::with_sandbox(Arc::new(SandboxConfig {
        backend: crate::infra::sandbox_config::SandboxBackend::Docker {
            image: "kervan-sandbox:latest".into(),
        },
        ..SandboxConfig::default()
    }));
    assert!(tool_with_sandbox.prompt().contains("sandbox"));
    assert!(tool_with_sandbox.prompt().contains("Docker"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_bash_sandbox_output_includes_sandbox_field() {
    // Only test the "sandbox: none" path (default config) to avoid needing Docker
    let tool = BashTool::with_sandbox(Arc::new(SandboxConfig::default()));
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(json!({"command": "echo sandbox_test"}), &ctx, &progress)
        .await
        .unwrap();

    assert!(!result.is_error);
    // When sandbox is set (even to None backend), output includes sandbox field
    assert!(result.data.get("sandbox").is_some());
}

use super::*;
use serde_json::json;
use std::sync::Arc;

struct NoopProgress;
#[async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _id: &str, _data: Value) {}
}

fn make_context() -> ToolContext {
    let (tx, rx) = tokio::sync::watch::channel(false);
    std::mem::forget(tx);
    ToolContext {
        cwd: std::env::temp_dir(),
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

#[test]
fn test_allowed_child_env_windows_case_insensitive_and_system_vars() {
    let ambient: Vec<(OsString, OsString)> = vec![
        ("Path".into(), r"C:\Windows\System32".into()),
        ("SystemRoot".into(), r"C:\Windows".into()),
        ("UserProfile".into(), r"C:\Users\tester".into()),
        ("Temp".into(), r"C:\Temp".into()),
        ("ComSpec".into(), r"C:\Windows\System32\cmd.exe".into()),
        ("openai_api_key".into(), "sk-should-not-leak".into()),
        ("ld_preload".into(), "evil.dll".into()),
    ];
    let selected = allowed_child_env(&ambient, &["openai_api_key".to_string()]);
    let names: Vec<String> = selected
        .iter()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();

    assert!(names.contains(&"Path".to_string()));
    assert!(names.contains(&"SystemRoot".to_string()));
    assert!(names.contains(&"UserProfile".to_string()));
    assert!(names.contains(&"Temp".to_string()));
    assert!(names.contains(&"ComSpec".to_string()));
    assert!(!names
        .iter()
        .any(|n| n.eq_ignore_ascii_case("openai_api_key")));
    assert!(!names.iter().any(|n| n.eq_ignore_ascii_case("ld_preload")));
    assert_eq!(
        crate::config::ignored_bash_env_allowlist_names(&[
            "openai_api_key".to_string(),
            "ld_preload".to_string(),
            "MY_BUILD_FLAG".to_string(),
        ]),
        vec!["openai_api_key".to_string(), "ld_preload".to_string()]
    );
}

#[tokio::test]
async fn test_bash_pwsh_echo() {
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(json!({"command": "Write-Output 'hello'"}), &ctx, &progress)
        .await
        .unwrap();

    assert!(!result.is_error);
    let stdout = result.data.get("stdout").unwrap().as_str().unwrap();
    assert_eq!(stdout.trim(), "hello");
}

#[tokio::test]
async fn test_bash_pwsh_failing_command() {
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(json!({"command": "exit 1"}), &ctx, &progress)
        .await
        .unwrap();

    // Non-zero exit is the command's outcome, not a tool malfunction; the
    // exit code stays visible in the payload.
    assert!(!result.is_error);
    assert_eq!(result.data.get("exit_code").unwrap().as_i64().unwrap(), 1);
}

#[tokio::test]
async fn test_bash_pwsh_timeout() {
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(
            json!({"command": "Start-Sleep -Seconds 10", "timeout": 100}),
            &ctx,
            &progress,
        )
        .await;

    assert!(result.is_err());
    match result.unwrap_err() {
        ToolError::Timeout(ms) => assert_eq!(ms, 100),
        other => panic!("Expected Timeout, got {:?}", other),
    }
}

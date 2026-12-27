use super::*;
use serde_json::json;
use std::sync::Arc;

#[cfg(unix)]
struct NoopProgress;
#[cfg(unix)]
#[async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _id: &str, _data: Value) {}
}

fn make_context() -> ToolContext {
    let (tx, rx) = tokio::sync::watch::channel(false);
    // Keep tx alive — dropping it would cause the abort future to resolve immediately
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
fn test_allowed_child_env_is_allowlisted() {
    let ambient: Vec<(OsString, OsString)> = vec![
        ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
        ("HOME".into(), "/home/tester".into()),
        ("LC_ALL".into(), "C.UTF-8".into()),
        ("XDG_CACHE_HOME".into(), "/home/tester/.cache".into()),
        // Neither allowlisted nor on the sensitive denylist: the old
        // denylist model leaked exactly this kind of variable.
        ("SOME_NEW_VENDOR_TOKEN".into(), "secret-value".into()),
        // On the sensitive denylist.
        ("OPENAI_API_KEY".into(), "sk-should-not-leak".into()),
        // Shell-behaviour and loader injection surface.
        ("BASH_ENV".into(), "/tmp/evil.sh".into()),
        ("LD_PRELOAD".into(), "/tmp/evil.so".into()),
        ("SSH_AUTH_SOCK".into(), "/tmp/agent.sock".into()),
    ];
    let selected = allowed_child_env(&ambient, &[]);
    let names: Vec<String> = selected
        .iter()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();

    assert!(names.contains(&"PATH".to_string()));
    assert!(names.contains(&"HOME".to_string()));
    assert!(names.contains(&"LC_ALL".to_string()));
    assert!(names.contains(&"XDG_CACHE_HOME".to_string()));
    assert!(!names.contains(&"SOME_NEW_VENDOR_TOKEN".to_string()));
    assert!(!names.contains(&"OPENAI_API_KEY".to_string()));
    assert!(!names.contains(&"BASH_ENV".to_string()));
    assert!(!names.contains(&"LD_PRELOAD".to_string()));
    assert!(!names.contains(&"SSH_AUTH_SOCK".to_string()));
}

#[test]
fn test_allowed_child_env_extra_list_and_denylist_precedence() {
    let ambient: Vec<(OsString, OsString)> = vec![
        ("MY_BUILD_FLAG".into(), "1".into()),
        ("OPENAI_API_KEY".into(), "sk-should-not-leak".into()),
    ];

    // Opting a name back in through the config works…
    let selected = allowed_child_env(&ambient, &["MY_BUILD_FLAG".to_string()]);
    let names: Vec<String> = selected
        .iter()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&"MY_BUILD_FLAG".to_string()));

    // …but the sensitive denylist still wins over the extra list.
    let selected = allowed_child_env(&ambient, &["OPENAI_API_KEY".to_string()]);
    let names: Vec<String> = selected
        .iter()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();
    assert!(!names.contains(&"OPENAI_API_KEY".to_string()));

    // PATH is always supplied so `env_clear` cannot make `ls` unresolvable.
    assert!(names.contains(&"PATH".to_string()));
    let path = selected
        .iter()
        .find(|(key, _)| key == "PATH")
        .map(|(_, value)| value.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(path, default_path_fallback());
}

#[test]
fn env_extra_cannot_readmit_loader_or_shell_injection_vars() {
    let ambient: Vec<(OsString, OsString)> = vec![
        ("LD_PRELOAD".into(), "/tmp/evil.so".into()),
        ("BASH_ENV".into(), "/tmp/evil.sh".into()),
        ("MY_BUILD_FLAG".into(), "1".into()),
    ];
    let extra = [
        "LD_PRELOAD".to_string(),
        "BASH_ENV".to_string(),
        "MY_BUILD_FLAG".to_string(),
    ];
    let names: Vec<String> = allowed_child_env(&ambient, &extra)
        .iter()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();

    assert!(!names.contains(&"LD_PRELOAD".to_string()));
    assert!(!names.contains(&"BASH_ENV".to_string()));
    // Opting a plain variable back in still works.
    assert!(names.contains(&"MY_BUILD_FLAG".to_string()));
}

#[test]
fn env_gaps_name_addable_and_blocked_variables() {
    // `env_allowlist_gaps` reads the process-global list, so this reader must
    // take the same lock as the writer, or a sibling test that installs
    // `CFLAGS` can make the expectation below flap.
    let _knobs = crate::config::tests::KNOB_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _restore = crate::config::tests::EnvAllowlistGuard::capture();
    let ambient: Vec<(OsString, OsString)> = vec![
        ("CFLAGS".into(), "-O2".into()),
        ("PATH".into(), "/usr/bin".into()),
        ("KUBECONFIG".into(), "/tmp/kube".into()),
    ];
    let gaps = env_allowlist_gaps(&ambient);
    assert_eq!(gaps.addable, vec!["CFLAGS".to_string()]);
    assert_eq!(gaps.blocked, vec!["KUBECONFIG".to_string()]);
}

#[test]
fn env_gaps_honour_the_configured_allowlist() {
    // The two preceding gap tests never set `extra`, so a regression where
    // the configured list is ignored entirely would leave them green.
    let _knobs = crate::config::tests::KNOB_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _restore = crate::config::tests::EnvAllowlistGuard::capture();
    let ambient: Vec<(OsString, OsString)> =
        vec![(OsString::from("CFLAGS"), OsString::from("-O2"))];

    crate::config::set_bash_env_allowlist(vec!["CFLAGS".to_string()]);
    let configured = env_allowlist_gaps(&ambient);
    assert!(
        configured.is_empty(),
        "a configured variable is not a gap: {configured:?}"
    );

    crate::config::set_bash_env_allowlist(Vec::new());
    let unconfigured = env_allowlist_gaps(&ambient);
    assert_eq!(unconfigured.addable, vec!["CFLAGS".to_string()]);
}

#[test]
fn env_gaps_are_silent_when_nothing_interesting_is_set() {
    // Reads the same process-global as its siblings; take the lock so the
    // suite has one rule rather than an exception nobody remembers.
    let _knobs = crate::config::tests::KNOB_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _restore = crate::config::tests::EnvAllowlistGuard::capture();
    let ambient: Vec<(OsString, OsString)> = vec![("PATH".into(), "/usr/bin".into())];
    assert!(env_allowlist_gaps(&ambient).is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn test_bash_echo() {
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(json!({"command": "echo hello"}), &ctx, &progress)
        .await
        .unwrap();

    assert!(!result.is_error);
    let stdout = result.data.get("stdout").unwrap().as_str().unwrap();
    assert_eq!(stdout.trim(), "hello");
}

#[cfg(unix)]
#[tokio::test]
async fn test_bash_failing_command() {
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(json!({"command": "exit 1"}), &ctx, &progress)
        .await
        .unwrap();

    // A non-zero exit code is the command's outcome, not a tool failure:
    // is_error stays false for health accounting, and the exit code remains
    // visible in the payload the model sees.
    assert!(!result.is_error);
    assert_eq!(result.data.get("exit_code").unwrap().as_i64().unwrap(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn test_bash_nonzero_exit_codes_are_not_tool_errors() {
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    for code in [1, 2, 101] {
        let result = tool
            .call(json!({"command": format!("exit {code}")}), &ctx, &progress)
            .await
            .unwrap();
        assert!(!result.is_error, "exit {code} must not be a tool error");
        assert_eq!(
            result.data.get("exit_code").unwrap().as_i64().unwrap(),
            code,
            "exit code {code} must stay visible in the output"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_bash_signal_killed_child_is_a_tool_error() {
    // A child killed by a signal has no exit code (`exit_code: -1`): that
    // is abnormal termination, not a command outcome, so it counts as a
    // tool failure — a permanently segfaulting shell must still degrade.
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(json!({"command": "kill -9 $$"}), &ctx, &progress)
        .await
        .unwrap();

    assert!(result.is_error, "signal-killed child must be a tool error");
    assert_eq!(result.data.get("exit_code").unwrap().as_i64().unwrap(), -1);
}

#[cfg(unix)]
#[tokio::test]
async fn test_bash_timeout() {
    let tool = BashTool::new();
    let ctx = make_context();
    let progress = NoopProgress;

    let result = tool
        .call(
            json!({"command": "sleep 10", "timeout": 100}),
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

#[tokio::test]
async fn test_bash_validate_missing_command() {
    let tool = BashTool::new();
    let ctx = make_context();

    let result = tool.validate_input(&json!({}), &ctx).await;
    assert!(matches!(result, ValidationResult::Invalid { .. }));
}

#[test]
fn test_bash_properties() {
    let tool = BashTool::new();
    // The surface name is OS-neutral; the old names stay dispatchable
    // aliases so a model that reaches for `Bash` on Windows does not get a
    // different failure than on Unix (#870).
    assert_eq!(tool.name(), "Shell");
    for alias in ["Bash", "sh", "pwsh"] {
        assert!(
            tool.aliases().iter().any(|a| a.eq_ignore_ascii_case(alias)),
            "missing alias {alias}"
        );
    }
    assert!(!tool.is_read_only(&json!({})));
    assert!(!tool.is_concurrency_safe(&json!({})));
}

#[test]
fn test_bash_contract_and_prompt_are_platform_gated() {
    let tool = BashTool::new();
    let schema = tool.input_schema();
    let schema_desc = schema.description.as_deref().unwrap_or("");
    let cmd_desc = schema
        .properties
        .as_ref()
        .and_then(|p| p.get("command"))
        .and_then(|c| c.get("description"))
        .and_then(|d| d.as_str())
        .unwrap_or("");
    let prompt = tool.prompt();

    if cfg!(windows) {
        assert!(schema_desc.contains("PowerShell (pwsh)"));
        assert!(cmd_desc.contains("PowerShell (pwsh)"));
        assert!(prompt.contains("pwsh -NoProfile -NonInteractive -Command"));
        assert!(prompt.contains("SYSTEMROOT"));
    } else {
        assert!(schema_desc.contains("bash"));
        assert!(cmd_desc.contains("bash"));
        assert!(prompt.contains("Execute bash commands"));
    }
}

#[test]
fn test_truncate_output_preserves_utf8_and_marks_output() {
    let output = truncate_output("aébc", 2, false);
    assert_eq!(output, "a\n[output truncated at 2 bytes]");
}

#[test]
fn test_truncate_output_marks_capped_result_even_below_cap() {
    // Redaction can shrink the captured bytes below the cap; the
    // hit_cap flag must still mark the result as truncated.
    let output = truncate_output("short", 200_000, true);
    assert_eq!(output, "short\n[output truncated at 200000 bytes]");
}

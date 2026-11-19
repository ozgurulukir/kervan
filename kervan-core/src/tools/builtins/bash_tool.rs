use async_trait::async_trait;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;

use crate::infra::sandbox_config::SandboxConfig;
use crate::tools::trait_def::*;

/// Environment variables stripped from every spawned child (Bash calls and
/// MCP server processes alike) so daemon credentials cannot leak into
/// subprocess environments. Explicit per-server `env` entries in mcp.json are
/// applied AFTER this removal and win — the list targets accidental leakage.
pub(crate) const SENSITIVE_ENV_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "DEEPSEEK_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "BRAVE_API_KEY",
    "BRAVE_SEARCH_API_KEY",
    "TELEGRAM_BOT_TOKEN",
    "FEISHU_APP_SECRET",
    "FEISHU_APP_ID",
    "WHATSAPP_TOKEN",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_ACCESS_KEY_ID",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "KERVAN_API_KEY",
    // Uncovered credential surface named in issue #443: the fixed list
    // below is still a partial mitigation (an allowlist inversion is a
    // broader policy change), but the named variables no longer leak.
    "SSH_AUTH_SOCK",
    "KUBECONFIG",
    "DOCKER_HOST",
    "DOCKER_CONFIG",
    "NPM_TOKEN",
    "CARGO_REGISTRY_TOKEN",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "AZURE_CLIENT_SECRET",
    "SLACK_BOT_TOKEN",
    "DISCORD_TOKEN",
    "HF_TOKEN",
    "VERCEL_TOKEN",
];

/// Environment variables passed through to a Bash child (issue #443-B).
///
/// The child environment is rebuilt from this allowlist rather than filtered
/// by a denylist. A denylist can never be complete — any credential variable
/// minted after this build would leak silently — so the default is "not
/// inherited" and users opt specific names back in with
/// `bash_env_allowlist` in the config.
///
/// Not inheritable at all: `LD_PRELOAD`, `LD_LIBRARY_PATH`, `BASH_ENV`, `ENV`,
/// `SHELLOPTS`, `PS4`, `IFS` (see `NEVER_INHERIT_ENV_KEYS`) and
/// `SSH_AUTH_SOCK`, `KUBECONFIG`, `DOCKER_HOST` (see `SENSITIVE_ENV_KEYS`).
/// Naming any of them in `bash_env_allowlist` does not re-admit them.
pub(crate) const SAFE_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "COLORTERM",
    "PWD",
    "TMPDIR",
    "TZ",
    "LANG",
    "LANGUAGE",
    "DISPLAY",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "SSH_TTY",
    "XDG_RUNTIME_DIR",
];

/// Variable-name prefixes passed through wholesale. `LC_*` carries locale
/// selection (needed for correct `sort`, `grep` ranges and terminal width);
/// nothing under `XDG_` is a credential.
pub(crate) const SAFE_ENV_PREFIXES: &[&str] = &["LC_", "XDG_"];

/// Variables never inherited, even when named in `bash_env_allowlist`.
///
/// These change how the child's dynamic loader or shell behaves, which is code
/// execution inside the tool rather than configuration. `SENSITIVE_ENV_KEYS`
/// covers credentials; this covers the injection surface, so the promise in the
/// `SAFE_ENV_KEYS` doc comment is enforced rather than merely implied by
/// absence from the allowlist.
pub(crate) const NEVER_INHERIT_ENV_KEYS: &[&str] = &[
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "LD_DEBUG",
    "BASH_ENV",
    "ENV",
    "SHELLOPTS",
    "BASHOPTS",
    "PS4",
    "IFS",
    "PROMPT_COMMAND",
];

/// Select the variables a Bash child inherits.
///
/// Pure so the policy is unit-testable without mutating the process
/// environment. Rules, in order: allowed by name, by prefix, or by explicit
/// configuration; then the sensitive denylist wins, so a name on both lists is
/// dropped. `PATH` is always present with a sane fallback, because `env_clear`
/// without it makes even `ls` unresolvable.
pub(crate) fn allowed_child_env(
    ambient: &[(OsString, OsString)],
    extra: &[String],
) -> Vec<(OsString, OsString)> {
    let mut selected: Vec<(OsString, OsString)> = Vec::new();
    for (key, value) in ambient {
        let name = key.to_string_lossy();
        let allowlisted = SAFE_ENV_KEYS.contains(&name.as_ref())
            || SAFE_ENV_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
            || extra.iter().any(|configured| configured == name.as_ref());
        if !allowlisted {
            continue;
        }
        if SENSITIVE_ENV_KEYS
            .iter()
            .any(|sensitive| *sensitive == name.as_ref())
        {
            continue;
        }
        if NEVER_INHERIT_ENV_KEYS
            .iter()
            .any(|blocked| *blocked == name.as_ref())
        {
            continue;
        }
        selected.push((key.clone(), value.clone()));
    }
    if !selected.iter().any(|(key, _)| key == "PATH") {
        selected.push((
            OsString::from("PATH"),
            OsString::from("/usr/local/bin:/usr/bin:/bin"),
        ));
    }
    selected
}

/// Environment variables that commonly steer builds and toolchains. If one is
/// set for the daemon but is not allowlisted, a Bash child cannot see it, which
/// surfaces later as an unexplained build failure ("it worked before"). Named
/// here so the daemon can warn once at startup instead.
pub const BUILD_ENV_OF_INTEREST: &[&str] = &[
    "CC",
    "CXX",
    "CFLAGS",
    "CXXFLAGS",
    "CPPFLAGS",
    "LDFLAGS",
    "RUSTFLAGS",
    "PKG_CONFIG_PATH",
    "GOPATH",
    "GOFLAGS",
    "JAVA_HOME",
    "MAVEN_OPTS",
    "GRADLE_OPTS",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "NIX_PATH",
    "NIX_PROFILES",
    "KUBECONFIG",
    "SSH_AUTH_SOCK",
    "DOCKER_HOST",
    "AWS_PROFILE",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// The gap between the daemon's environment and what a Bash child inherits.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnvAllowlistGaps {
    /// Set for the daemon, absent from children, and addable via
    /// `bash_env_allowlist`.
    pub addable: Vec<String>,
    /// Set for the daemon, absent from children, and never addable because the
    /// name is on the sensitive denylist.
    pub blocked: Vec<String>,
}

impl EnvAllowlistGaps {
    pub fn is_empty(&self) -> bool {
        self.addable.is_empty() && self.blocked.is_empty()
    }
}

/// Compare `ambient` against the allowlist policy for the build variables
/// operators actually rely on, so startup can name them instead of letting the
/// change stay silent.
pub fn env_allowlist_gaps(ambient: &[(OsString, OsString)]) -> EnvAllowlistGaps {
    let extra = crate::config::bash_env_allowlist_extra();
    let mut gaps = EnvAllowlistGaps::default();

    for name in BUILD_ENV_OF_INTEREST {
        if !ambient.iter().any(|(key, _)| key.to_str() == Some(*name)) {
            continue;
        }
        let candidate = [(OsString::from(*name), OsString::from(""))];
        let inherited = allowed_child_env(&candidate, &extra)
            .iter()
            .any(|(key, _)| key.to_str() == Some(*name));
        if inherited {
            continue;
        }
        // Classified with the same predicate the setter warns with, so a name
        // the configuration can never apply is never advertised as "add it to
        // bash_env_allowlist" — advice that could not possibly work.
        if crate::config::ignored_bash_env_allowlist_names(&[(*name).to_string()]).is_empty() {
            gaps.addable.push((*name).to_string());
        } else {
            gaps.blocked.push((*name).to_string());
        }
    }
    gaps
}

/// BashTool - executes shell commands via /bin/bash -c
///
/// Optionally wraps commands through a sandbox (Bubblewrap / Docker) when
/// a `SandboxConfig` with a non-None backend is provided.
pub struct BashTool {
    sandbox: Option<Arc<SandboxConfig>>,
}

impl Default for BashTool {
    fn default() -> Self {
        Self::new()
    }
}

impl BashTool {
    /// Create a BashTool with no sandbox (direct execution).
    pub fn new() -> Self {
        Self { sandbox: None }
    }

    /// Create a BashTool with the given sandbox configuration.
    pub fn with_sandbox(sandbox: Arc<SandboxConfig>) -> Self {
        Self {
            sandbox: Some(sandbox),
        }
    }

    const DEFAULT_TIMEOUT_MS: u64 = 120_000;

    /// Per-stream output cap. Aligned with the executor's tool-result
    /// threshold (`tool_output_threshold_chars`, default 200 KB): the
    /// executor truncates tool output at that threshold anyway, so
    /// buffering more only risks memory for content discarded downstream.
    /// Applied as a RUNNING cap while the child runs, not after exit.
    fn output_cap_bytes() -> usize {
        crate::config::tool_output_threshold()
    }

    /// Build the actual command parts to execute.
    /// Returns (program, args) — either sandboxed or direct.
    fn build_command(&self, raw_command: &str, cwd: &Path) -> (String, Vec<String>) {
        if let Some(ref sandbox_cfg) = self.sandbox {
            match &sandbox_cfg.backend {
                crate::infra::sandbox_config::SandboxBackend::None => {
                    // SandboxConfig exists but backend is None → direct execution
                    (
                        "/bin/bash".to_string(),
                        vec!["-c".to_string(), raw_command.to_string()],
                    )
                }
                _ => {
                    // Build sandbox command as proper argument vector (no shell wrapping)
                    let args = sandbox_cfg.build_command_args(raw_command, cwd);
                    // First element is the program, rest are args
                    if args.is_empty() {
                        (
                            "/bin/bash".to_string(),
                            vec!["-c".to_string(), raw_command.to_string()],
                        )
                    } else {
                        let program = args[0].clone();
                        let cmd_args = args[1..].to_vec();
                        (program, cmd_args)
                    }
                }
            }
        } else {
            // No sandbox config at all → direct execution
            (
                "/bin/bash".to_string(),
                vec!["-c".to_string(), raw_command.to_string()],
            )
        }
    }
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "Bash"
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "command": {
                    "type": "string",
                    "description": "The bash command to execute"
                },
                "timeout": {
                    "type": "integer",
                    "description": "Timeout in milliseconds (default: 120000)"
                }
            })),
            required: Some(vec!["command".to_string()]),
            description: Some("Execute a bash command".to_string()),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        false
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    fn prompt(&self) -> String {
        let sandbox_desc = match &self.sandbox {
            Some(cfg) => format!(" (sandbox: {})", cfg.description()),
            None => String::new(),
        };
        format!(
            "Execute bash commands. Use this to run shell commands on the system.{}\n\
             The child environment is rebuilt from an allowlist (PATH, HOME, USER, SHELL, TERM, \
             LANG, LC_*, XDG_*, toolchain homes); any other variable is NOT inherited. If a build \
             needs something like CC, CFLAGS or RUSTFLAGS that is missing, ask the operator to add \
             it to \"bash_env_allowlist\" rather than working around it.",
            sandbox_desc
        )
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        match input.get("command").and_then(|v| v.as_str()) {
            Some(cmd) if !cmd.is_empty() => {
                // Security: check against dangerous command blocklist
                if let Err(reason) = crate::engine::security::check_dangerous_command(cmd) {
                    return ValidationResult::Invalid {
                        message: format!("Command blocked for safety: {}", reason),
                        code: Some("DANGEROUS_COMMAND".to_string()),
                    };
                }
                ValidationResult::Ok
            }
            _ => ValidationResult::Invalid {
                message: "Missing or empty 'command' field".to_string(),
                code: None,
            },
        }
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let command = input
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'command' field".to_string()))?;

        let timeout_ms = input
            .get("timeout")
            .and_then(|v| v.as_u64())
            .unwrap_or(Self::DEFAULT_TIMEOUT_MS)
            .min(crate::config::bash_max_timeout_ms());

        let timeout_duration = Duration::from_millis(timeout_ms);

        // Build command — sandboxed or direct
        let (program, args) = self.build_command(command, &context.cwd);

        let mut cmd = tokio::process::Command::new(&program);
        for arg in &args {
            cmd.arg(arg);
        }

        // Environment hygiene (issue #443-B): rebuild the child environment
        // from an allowlist instead of filtering a denylist. Anything not
        // built in and not named in `bash_env_allowlist` is dropped, so a
        // credential variable this build has never heard of does not leak.
        let ambient: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        let allowlisted = allowed_child_env(&ambient, &crate::config::bash_env_allowlist_extra());
        cmd.env_clear();
        for (key, value) in allowlisted {
            cmd.env(key, value);
        }

        // Spawn the child as its own process-group leader so abort/timeout
        // can signal the whole tree with `kill(-pid)` — otherwise
        // descendants (`make`, `cargo test`, `a && b`) survive the kill of
        // the direct PID and keep mutating the workspace. Windows has no
        // process groups here; a Job-object tree kill is out of scope and
        // the direct-PID `kill_on_drop` backstop still applies.
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd
            .kill_on_drop(true)
            .current_dir(&context.cwd)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| {
                ToolError::ExecutionFailed(format!(
                    "Failed to spawn '{}' (sandbox: {}): {}",
                    program,
                    self.sandbox
                        .as_ref()
                        .map(|s| s.description())
                        .unwrap_or("none"),
                    e
                ))
            })?;

        // Get child PID so we can kill its process group from the abort and
        // timeout paths (on unix the group id equals the child PID).
        let child_id = child.id();
        let output_cap = Self::output_cap_bytes();

        // Take the pipes and read them incrementally with a hard running
        // cap — never `wait_with_output()`, which drains both pipes fully
        // into memory and only truncates after exit (one `yes` OOMs the
        // daemon before any truncation runs).
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        // Race: wait for child vs timeout vs abort signal
        let abort_signal = context.abort_signal.clone();
        let result = tokio::select! {
            r = async {
                match tokio::time::timeout(timeout_duration, async {
                    // Kill on the FIRST cap, not after both readers join
                    // (#443 finding 3): if stdout hits the cap while a
                    // backgrounded child holds stderr open, the join used
                    // to never complete and the call waited out the whole
                    // timeout. The tree is killed as soon as either stream
                    // caps; the remaining reader then drains to EOF.
                    let mut stdout_fut = Box::pin(read_capped_owned(stdout_pipe, output_cap));
                    let mut stderr_fut = Box::pin(read_capped_owned(stderr_pipe, output_cap));
                    let mut stdout_res: Option<std::io::Result<(Vec<u8>, bool)>> = None;
                    let mut stderr_res: Option<std::io::Result<(Vec<u8>, bool)>> = None;
                    let mut killed = false;
                    let ((stdout_bytes, stdout_capped), (stderr_bytes, stderr_capped)) = loop {
                        tokio::select! {
                            r = &mut stdout_fut, if stdout_res.is_none() => {
                                stdout_res = Some(r);
                                if matches!(&stdout_res, Some(Ok((_, true)))) && !killed {
                                    kill_process_tree(child_id);
                                    killed = true;
                                }
                            }
                            r = &mut stderr_fut, if stderr_res.is_none() => {
                                stderr_res = Some(r);
                                if matches!(&stderr_res, Some(Ok((_, true)))) && !killed {
                                    kill_process_tree(child_id);
                                    killed = true;
                                }
                            }
                            else => match (stdout_res.take(), stderr_res.take()) {
                                (Some(Ok(a)), Some(Ok(b))) => break (a, b),
                                (Some(Err(e)), _) | (_, Some(Err(e))) => {
                                    return Err(ToolError::ExecutionFailed(format!(
                                        "Command execution failed: {}",
                                        e
                                    )));
                                }
                                _ => unreachable!("both readers must resolve"),
                            }
                        }
                    };
                    let status = child.wait().await?;
                    Ok((status, stdout_bytes, stderr_bytes, stdout_capped, stderr_capped))
                })
                .await
                {
                    Ok(Ok((status, out, err, out_capped, err_capped))) => {
                        Ok((status, out, err, out_capped, err_capped))
                    }
                    Ok(Err(e)) => Err(ToolError::ExecutionFailed(format!(
                        "Command execution failed: {}",
                        e
                    ))),
                    Err(_) => Err(ToolError::Timeout(timeout_ms)),
                }
            } => r,
            _ = async {
                let mut rx = abort_signal.as_ref().clone();
                // Only abort if the value actually changed to true.
                // A dropped sender with value=false is not an abort.
                loop {
                    if *rx.borrow() {
                        break; // abort signal received
                    }
                    if rx.changed().await.is_err() {
                        // Sender dropped without setting to true — don't abort
                        std::future::pending::<()>().await;
                    }
                }
            } => Err(ToolError::Aborted),
        };

        // Abort and timeout must not leave orphaned descendants behind:
        // the `kill_on_drop` backstop only signals the direct child.
        if matches!(result, Err(ToolError::Aborted) | Err(ToolError::Timeout(_))) {
            kill_process_tree(child_id);
        }

        match result {
            Ok((status, stdout_bytes, stderr_bytes, stdout_capped, stderr_capped)) => {
                let raw_stdout = String::from_utf8_lossy(&stdout_bytes);
                let raw_stderr = String::from_utf8_lossy(&stderr_bytes);
                let stdout = crate::engine::security::redact_secrets(&raw_stdout);
                let stderr = crate::engine::security::redact_secrets(&raw_stderr);

                let exit_code = status.code().unwrap_or(-1);
                let is_error = !status.success();

                // Include sandbox info in output when sandboxed
                let stdout = truncate_output(&stdout, output_cap, stdout_capped);
                let stderr = truncate_output(&stderr, output_cap, stderr_capped);
                let combined = if stderr.is_empty() {
                    stdout.clone()
                } else if stdout.is_empty() {
                    stderr.clone()
                } else {
                    format!("{}\n{}", stdout, stderr)
                };

                let result_data = if self.sandbox.is_some() {
                    json!({
                        "stdout": stdout.as_str(),
                        "stderr": stderr.as_str(),
                        "exit_code": exit_code,
                        "output": combined,
                        "sandbox": self.sandbox.as_ref().map(|s| s.description()).unwrap_or("none"),
                    })
                } else {
                    json!({
                        "stdout": stdout.as_str(),
                        "stderr": stderr.as_str(),
                        "exit_code": exit_code,
                        "output": combined,
                    })
                };

                Ok(ToolResult {
                    data: result_data,
                    is_error,
                })
            }
            Err(e) => Err(e),
        }
    }
}

/// Owning-buffer variant of `read_capped` for the select-based kill-on-
/// first-cap race (#443 finding 3): each reader owns its buffer so the
/// two futures can be polled independently.
async fn read_capped_owned<R: tokio::io::AsyncRead + Unpin>(
    reader: Option<R>,
    cap: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let capped = read_capped(reader, cap, &mut buf).await?;
    Ok((buf, capped))
}

/// Read `reader` into `buf` with a hard running cap: at most `cap + 1`
/// bytes are ever buffered. Returns true when the cap was reached (more
/// output may follow — the caller kills the child so a writer blocked on
/// the full pipe cannot hang the read).
async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    reader: Option<R>,
    cap: usize,
    buf: &mut Vec<u8>,
) -> std::io::Result<bool> {
    let Some(reader) = reader else {
        return Ok(false);
    };
    let mut limited = reader.take((cap as u64) + 1);
    limited.read_to_end(buf).await?;
    Ok(buf.len() > cap)
}

/// Kill the child's whole process tree. On unix the child is spawned as a
/// process-group leader (`process_group(0)`), so `kill(-pid, SIGKILL)`
/// reaches every descendant (`make`, `cargo test`, `a && b`), not just the
/// direct child. Windows: no process groups here — a Job-object tree kill
/// is out of scope; the direct-PID `kill_on_drop` backstop still applies.
fn kill_process_tree(child_id: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = child_id {
        if pid > 0 {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = child_id;
}

/// Bound `output` at `max_bytes` and mark truncation. `hit_cap` forces the
/// marker even when redaction shrank the captured bytes below the cap, so
/// a capped result is always reported as truncated.
fn truncate_output(output: &str, max_bytes: usize, hit_cap: bool) -> String {
    if output.len() <= max_bytes && !hit_cap {
        return output.to_string();
    }

    let mut end = max_bytes.min(output.len());
    while end > 0 && !output.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[output truncated at {} bytes]",
        &output[..end],
        max_bytes
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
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
        assert_eq!(path, "/usr/local/bin:/usr/bin:/bin");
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

        assert!(result.is_error);
        assert_eq!(result.data.get("exit_code").unwrap().as_i64().unwrap(), 1);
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
        assert_eq!(tool.name(), "Bash");
        assert!(!tool.is_read_only(&json!({})));
        assert!(!tool.is_concurrency_safe(&json!({})));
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
        assert_eq!(program, "/bin/bash");
        assert_eq!(args, vec!["-c", "echo hello"]);
    }

    #[test]
    fn test_build_command_sandbox_none_backend() {
        let tool = BashTool::with_sandbox(Arc::new(SandboxConfig::default()));
        let (program, args) = tool.build_command("echo hello", Path::new("/tmp"));
        // Default backend is None → direct execution
        assert_eq!(program, "/bin/bash");
        assert_eq!(args, vec!["-c", "echo hello"]);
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
}

//! Async command execution utilities.
//!
//! Wraps `std::process::Command` in `tokio::task::spawn_blocking` to prevent
//! blocking the tokio async runtime's worker threads.
//!
//! Audit issue H1: all `std::process::Command` calls that run external processes
//! (git, gh, docker, which) must be wrapped in `spawn_blocking` when called from
//! an async context.

use std::path::Path;

/// Output of a command execution.
#[derive(Debug, Clone)]
pub struct CommandOutput {
    /// Exit status of the process.
    pub status: std::process::ExitStatus,
    /// Captured stdout as a UTF-8 string.
    pub stdout: String,
    /// Captured stderr as a UTF-8 string.
    pub stderr: String,
}

impl CommandOutput {
    /// Whether the command exited successfully.
    pub fn success(&self) -> bool {
        self.status.success()
    }
}

/// Run a command asynchronously using `spawn_blocking`.
///
/// This offloads the blocking `Command::output()` call to a dedicated thread pool,
/// preventing it from stalling the tokio async runtime.
///
/// # Arguments
/// * `program` - The executable to run (e.g. `"git"`, `"gh"`)
/// * `args` - Arguments to pass to the program
/// * `cwd` - Optional working directory
///
/// # Example
/// ```ignore
/// let output = run_command_async("git", &["status", "--porcelain"], Some(Path::new("."))).await?;
/// if output.success() {
///     println!("{}", output.stdout);
/// }
/// ```
/// Default wall-clock budget for helper invocations (#443 finding 4): the
/// callers are internal fixed-argv commands (git, gh, docker, which); a
/// hung child (network-backed CLI, hook waiting on stdin) used to consume
/// a blocking thread indefinitely.
pub const COMMAND_TIMEOUT_SECS: u64 = 300;

/// Hard capture ceiling per stream for helper invocations (#443 finding 4):
/// `Command::output()` used to buffer without bound.
pub const COMMAND_OUTPUT_CAP_BYTES: usize = 10 * 1024 * 1024;

pub async fn run_command_async(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
) -> std::io::Result<CommandOutput> {
    run_command_async_with_options(program, args, cwd, &[], COMMAND_TIMEOUT_SECS).await
}

/// Core helper: bounded timeout and per-stream output cap.
pub async fn run_command_async_with_options(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    env: &[(&str, &str)],
    timeout_secs: u64,
) -> std::io::Result<CommandOutput> {
    use tokio::io::AsyncReadExt;

    let mut cmd = crate::platform::process::tokio_command(program);
    cmd.args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null())
        // A timed-out or dropped helper must not orphan its children.
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| std::io::Error::new(e.kind(), format!("{program}: {e}")))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    async fn read_capped_pipe<R: tokio::io::AsyncRead + Unpin>(mut pipe: Option<R>) -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(p) = pipe.as_mut() {
            // Cap + 1: detect overflow without buffering unbounded data.
            let mut limited = p.take((COMMAND_OUTPUT_CAP_BYTES as u64) + 1);
            let _ = limited.read_to_end(&mut buf).await;
            if buf.len() > COMMAND_OUTPUT_CAP_BYTES {
                buf.truncate(COMMAND_OUTPUT_CAP_BYTES);
            }
        }
        buf
    }

    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs.max(1)), async {
        let (out, err) = tokio::join!(read_capped_pipe(stdout_pipe), read_capped_pipe(stderr_pipe));
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, out, err))
    })
    .await
    {
        Ok(Ok((status, out, err))) => Ok(CommandOutput {
            status,
            stdout: String::from_utf8_lossy(&out).into_owned(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => {
            // Timed out: kill the child (kill_on_drop also covers a dropped
            // future) and report a bounded, distinguishable result.
            let _ = child.start_kill();
            let status = child.wait().await?;
            Ok(CommandOutput {
                status,
                stdout: format!(
                    "[kervan] command timed out after {}s (output truncated)",
                    timeout_secs
                ),
                stderr: String::new(),
            })
        }
    }
}

/// Run a command asynchronously with additional environment variables.
///
/// Like [`run_command_async`] but allows passing environment variables.
pub async fn run_command_async_with_env(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    env: &[(&str, &str)],
) -> std::io::Result<CommandOutput> {
    run_command_async_with_options(program, args, cwd, env, COMMAND_TIMEOUT_SECS).await
}

/// Run a command asynchronously and check if it succeeds (boolean only).
///
/// Convenience wrapper for existence checks like `which <cmd>`.
pub async fn command_exists_async(cmd: &str) -> bool {
    run_command_async("which", &[cmd], None)
        .await
        .map(|o| o.success())
        .unwrap_or(false)
}

#[cfg(all(test, unix))]
mod command_tests {
    use super::*;

    /// #443 finding 4: a hung child returns within its budget with a
    /// distinguishable result instead of blocking a thread forever.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_async_times_out_a_hung_child() {
        let started = std::time::Instant::now();
        let output = run_command_async_with_options("sleep", &["60"], None, &[], 1)
            .await
            .expect("timeout must produce a result, not an error");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "must return promptly after the 1s budget (took {:?})",
            started.elapsed()
        );
        assert!(
            output.stdout.contains("timed out"),
            "timeout must be distinguishable in the output"
        );
    }

    /// #443 finding 4: a healthy command still works end-to-end.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_async_still_captures_a_healthy_command() {
        let output = run_command_async("echo", &["kervan-ok"], None)
            .await
            .expect("echo must succeed");
        assert!(output.success());
        assert_eq!(output.stdout.trim(), "kervan-ok");
    }

    /// #443 finding 4: oversized output is truncated at the cap.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_async_caps_oversized_output() {
        // head -c emits 11 MiB: past the 10 MiB helper cap.
        let output = run_command_async("head", &["-c", "11534336", "/dev/zero"], None)
            .await
            .expect("head must return");
        assert_eq!(
            output.stdout.len(),
            COMMAND_OUTPUT_CAP_BYTES,
            "output must be capped at the byte budget"
        );
    }

    /// #751: a child that closes stdout/stderr early and then hangs must still
    /// respect `timeout_secs` because `child.wait()` runs inside the timeout.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_async_times_out_when_child_closes_stdio_early() {
        let started = std::time::Instant::now();
        let output = run_command_async_with_options(
            "sh",
            &["-c", "exec >/dev/null 2>&1; sleep 60"],
            None,
            &[],
            1,
        )
        .await
        .expect("timeout must produce a result");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "must return promptly after 1s budget (took {:?})",
            started.elapsed()
        );
        assert!(output.stdout.contains("timed out"));
    }
}

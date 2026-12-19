//! End-to-end: the crash artifact a dead daemon left behind is reported on the
//! next boot (#807).
//!
//! The unit tests in `engine::crash_report` cover the reader in isolation. What
//! they cannot cover is the wiring the issue is *about*: that the daemon
//! actually scans at startup, says so once in its log, marks the artifacts
//! reported, reports them over the pre-handshake `health` RPC, and leaves every
//! file in place.
//!
//! No LLM call and no real `~/.kervan` is touched: `HOME` is a tempdir, the
//! model profile is a local mock endpoint that is never dialled, and the whole
//! fixture is removed on drop.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use kervan_core::platform::ipc;

const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

/// The panic message the daemon must quote back — operator input, the kind of
/// thing a real panic carries.
const PANIC_MESSAGE: &str = "planted crash: index out of bounds";

/// Deliberately distinctive so a log assertion can prove the backtrace never
/// travels: it is large, and only useful in the file itself.
const BACKTRACE_MARKER: &str = "BACKTRACE-FRAME-SHOULD-NOT-BE-REPORTED";

struct Fixture {
    root: PathBuf,
    home: PathBuf,
    xdg: PathBuf,
    child: Option<Child>,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "kervan-crash-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let home = root.join("home");
        let xdg = root.join("xdg");
        std::fs::create_dir_all(home.join(".kervan/crash")).unwrap();
        std::fs::create_dir_all(&xdg).unwrap();
        // A local mock profile: the daemon boots without an API key and never
        // dials it, because this test opens no turn.
        let config = json!({
            "primary_profile": "mock",
            "model_profiles": {
                "mock": {
                    "model": "mock-model",
                    "api_type": "anthropic",
                    "api_key": "sk-not-used-by-this-test",
                    "base_url": "http://127.0.0.1:1",
                }
            }
        });
        std::fs::write(
            home.join(".kervan/config.json"),
            serde_json::to_vec_pretty(&config).unwrap(),
        )
        .unwrap();
        Self {
            root,
            home,
            xdg,
            child: None,
        }
    }

    fn crash_dir(&self) -> PathBuf {
        self.home.join(".kervan/crash")
    }

    fn socket(&self) -> PathBuf {
        self.xdg.join("kervan.sock")
    }

    /// Where the daemon's own output lands. In detached `--daemon` mode stderr
    /// writes to `<state root>/logs/daemon.log` (#813).
    fn log_path(&self) -> PathBuf {
        self.home.join(".kervan/logs/daemon.log")
    }

    /// Plant the artifact exactly where the panic hook would have written it.
    fn plant_crash(&self, stamp: &str, pid: u32) -> PathBuf {
        let path = self.crash_dir().join(format!("{stamp}-{pid}.json"));
        let body = json!({
            "message": PANIC_MESSAGE,
            "backtrace": BACKTRACE_MARKER,
            "version": "2026.11.7",
            "pid": pid,
            "timestamp": "2026-11-30T21:06:50+00:00",
        });
        std::fs::write(&path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
        path
    }

    async fn start_daemon(&mut self) {
        let cwd = self.root.join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_kervan-core"))
            .arg("--daemon")
            .arg("--cwd")
            .arg(&cwd)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_RUNTIME_DIR", &self.xdg)
            .env_remove("KERVAN_HOME")
            .env_remove("JOURNAL_STREAM")
            .env_remove("INVOCATION_ID")
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                std::fs::File::create(self.xdg.join("daemon.stderr")).unwrap(),
            ))
            .spawn()
            .expect("spawn daemon");
        self.child = Some(child);
        // Wait for a *connectable* socket, not just the file: a SIGKILLed
        // previous daemon leaves the path behind, so existence proves nothing.
        let deadline = Instant::now() + BOOT_TIMEOUT;
        loop {
            if let Ok(stream) = ipc::connect(&self.socket()).await {
                drop(stream);
                return;
            }
            assert!(
                Instant::now() < deadline,
                "daemon never accepted a connection on {}",
                self.socket().display()
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(self.log_path()).unwrap_or_default()
    }

    /// SIGKILL: the daemon dies without a panic, so the second boot sees exactly
    /// the artifacts the test planted. The daemon opens its journal in append
    /// mode, so phase two is measured from a byte offset, not from zero.
    fn stop_daemon(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // A killed daemon leaves its socket path behind; the next boot would
        // otherwise look ready before it has bound.
        let _ = std::fs::remove_file(self.socket());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Send `health` on a fresh connection, **without** `initialize`: the daemon
/// serves that one RPC before the handshake, which is the whole point.
async fn health(socket: &Path) -> Value {
    let stream = ipc::connect(socket).await.expect("connect to daemon");
    let (mut reader, mut writer) = ipc::split_stream(stream);
    let mut frame =
        json!({"jsonrpc": "2.0", "id": 1, "method": "health", "params": {}}).to_string();
    frame.push('\n');
    writer.write_all(frame.as_bytes()).await.expect("write");
    // `split_stream` wraps the write half in a `BufWriter`: without this the
    // frame sits in the buffer and the daemon waits for a request that never
    // arrives.
    writer.flush().await.expect("flush");

    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut line = String::new();
    loop {
        line.clear();
        let read = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line)).await;
        match read {
            Ok(Ok(0)) => panic!("daemon closed the connection without answering `health`"),
            Ok(Ok(_)) => {
                let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                // Recovery RPCs are answered on this connection; anything that
                // is not our reply (a notification, say) is skipped.
                if msg.get("id") == Some(&json!(1)) {
                    assert!(
                        msg.get("error").is_none(),
                        "`health` must succeed before `initialize`: {msg}"
                    );
                    return msg.get("result").cloned().unwrap_or(Value::Null);
                }
            }
            Ok(Err(error)) => panic!("read failed: {error}"),
            Err(_) => assert!(Instant::now() < deadline, "no reply to `health`"),
        }
    }
}

/// Poll for a file that the daemon's startup path creates asynchronously.
async fn wait_for_file(path: &Path, what: &str) -> String {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what} never appeared at {}", path.display());
}

#[tokio::test]
async fn a_planted_crash_is_reported_on_the_next_boot() {
    let mut fixture = Fixture::new("report");
    let artifact = fixture.plant_crash("20261130T210650.123Z", 4242);
    let planted = std::fs::read(&artifact).unwrap();

    fixture.start_daemon().await;
    let report = health(&fixture.socket()).await;

    // 1. The pre-handshake payload names the previous fault...
    assert_eq!(
        report["last_crash"]["pid"],
        json!(4242),
        "health payload: {report}"
    );
    assert_eq!(report["last_crash"]["version"], json!("2026.11.7"));
    assert_eq!(report["last_crash"]["message"], json!(PANIC_MESSAGE));
    assert_eq!(report["crash_artifacts"], json!(1));
    assert!(
        report.get("crash_unreported").is_none(),
        "no counter: whether the crash is news is the journal line's answer, and \
         a counter could only mean `exists but was never announced`, which is \
         true of every artifact older than the newest one. payload: {report}"
    );
    // 2. ...and still answers the questions it already answered.
    assert!(report["uptime_s"].is_number());
    assert!(report["live_sessions"].is_number());

    // 3. The journal says it once, without the backtrace.
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut log = fixture.log_text();
    while !log.contains("previous kervan-core run crashed") && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
        log = fixture.log_text();
    }
    assert!(
        log.contains("previous kervan-core run crashed"),
        "startup must announce the crash; log was:\n{log}"
    );
    assert!(log.contains(PANIC_MESSAGE), "log must name the fault");
    assert!(
        !log.contains(BACKTRACE_MARKER),
        "the backtrace stays on disk; log was:\n{log}"
    );

    // 4. Reported, never destroyed: the bytes are untouched, and the marker
    //    next to them records that this boot already said so.
    assert_eq!(
        std::fs::read(&artifact).unwrap(),
        planted,
        "reporting must not rewrite the artifact"
    );
    let marker = wait_for_file(
        &fixture.crash_dir().join(".reported.json"),
        "reported marker",
    )
    .await;
    let reported: Vec<String> = serde_json::from_str::<Value>(&marker)
        .unwrap()
        .get("reported")
        .and_then(|value| value.as_array())
        .map(|names| {
            names
                .iter()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect()
        })
        .expect("marker carries a `reported` list");
    assert_eq!(reported, vec!["20261130T210650.123Z-4242.json".to_string()]);

    // 5. Second boot: same artifact, still reported, but no longer news — and
    //    the journal must not repeat itself. The log is append-only, so only
    //    what this boot wrote counts.
    let log_before_restart = fixture.log_text().len();
    fixture.stop_daemon();
    fixture.start_daemon().await;
    let second = health(&fixture.socket()).await;
    assert_eq!(second["last_crash"]["pid"], json!(4242));
    assert_eq!(second["crash_artifacts"], json!(1));
    assert!(
        second.get("crash_unreported").is_none(),
        "the second boot answers with the same two keys: {second}"
    );
    // Give the boot path a moment to log anything it was going to log.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = fixture.log_text();
    let this_boot = log
        .split_at_checked(log_before_restart)
        .map(|(_earlier, tail)| tail.to_string())
        .unwrap_or(log);
    assert!(
        !this_boot.contains("previous kervan-core run crashed"),
        "a crash reported once is not re-announced on every restart; this boot logged:\n{this_boot}"
    );
}

#[tokio::test]
async fn a_clean_previous_run_still_answers_health() {
    let mut fixture = Fixture::new("clean");

    fixture.start_daemon().await;
    let report = health(&fixture.socket()).await;

    assert_eq!(
        report["last_crash"],
        Value::Null,
        "no crash directory means no crash, not a missing field: {report}"
    );
    assert_eq!(report["crash_artifacts"], json!(0));
    assert!(!fixture
        .log_text()
        .contains("previous kervan-core run crashed"));
    assert!(!fixture.crash_dir().join(".reported.json").exists());
}

#[tokio::test]
async fn a_full_crash_history_does_not_re_announce_on_every_boot() {
    // A long history: one artifact is announced, and older reported artifacts
    // are folded into `crash/archive.jsonl` down to `MAX_RETAINED_CRASH_FILES`
    // without re-announcing on subsequent boots (#807, #817).
    let mut fixture = Fixture::new("history");
    let announced = kervan_core::engine::crash_report::MAX_REMEMBERED as u32;
    for minute in 0..announced {
        fixture.plant_crash(&format!("20261130T21{minute:02}00.000Z"), minute);
    }
    // Seed the marker as the earlier announcing boots would have left it:
    // rotation now archives only names it lists, never files merely older than
    // the newest reported one.
    let reported: Vec<String> = (0..announced)
        .map(|minute| format!("20261130T21{minute:02}00.000Z-{minute}.json"))
        .collect();
    std::fs::write(
        fixture.crash_dir().join(".reported.json"),
        serde_json::to_vec(&json!({ "reported": reported })).unwrap(),
    )
    .unwrap();

    fixture.start_daemon().await;
    let first = health(&fixture.socket()).await;
    assert_eq!(
        first["last_crash"]["pid"],
        json!(announced - 1),
        "the newest artifact is the one reported: {first}"
    );
    let _ = wait_for_file(
        &fixture.crash_dir().join(".reported.json"),
        "reported marker",
    )
    .await;

    let log_before_restart = fixture.log_text().len();
    fixture.stop_daemon();
    fixture.start_daemon().await;
    let second = health(&fixture.socket()).await;
    assert_eq!(second["last_crash"]["pid"], json!(announced - 1));
    let retained = kervan_core::engine::crash_report::MAX_RETAINED_CRASH_FILES;
    assert_eq!(
        second["crash_artifacts"],
        json!(retained),
        "older reported artifacts rotate to archive.jsonl: {second}"
    );
    let archive = std::fs::read_to_string(fixture.crash_dir().join("archive.jsonl"))
        .expect("archive.jsonl created on rotation");
    assert_eq!(archive.lines().count(), announced as usize - retained);

    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = fixture.log_text();
    let this_boot = log
        .split_at_checked(log_before_restart)
        .map(|(_earlier, tail)| tail.to_string())
        .unwrap_or(log);
    assert!(
        !this_boot.contains("previous kervan-core run crashed"),
        "the newest artifact was already reported; this boot must stay quiet:\n{this_boot}"
    );
}

#[tokio::test]
async fn a_crash_planted_after_startup_is_visible_to_health_without_restart() {
    // Sibling one-shot `kervan-core` runs share `<state root>/crash/`. When one
    // crashes while a long-lived daemon is up, `health` must observe it without
    // requiring a daemon restart (#819).
    let mut fixture = Fixture::new("livescan");
    fixture.start_daemon().await;
    let initial = health(&fixture.socket()).await;
    assert_eq!(initial["last_crash"], Value::Null);

    fixture.plant_crash("20261201T120000.000Z", 7777);
    let after = health(&fixture.socket()).await;
    assert_eq!(after["last_crash"]["pid"], json!(7777));
    assert_eq!(after["crash_artifacts"], json!(1));
}

#[tokio::test]
async fn a_non_daemon_process_does_not_consume_the_announcement() {
    // The panic hook is installed before argv dispatch, so a non-daemon
    // kervan-core shares the state root with the daemon. If it marked the
    // artifacts, its daemon would never announce the crash — the journal line
    // and the marker belong to the daemon only.
    let mut fixture = Fixture::new("nondaemon");
    fixture.plant_crash("20261130T210650.123Z", 4242);
    let cwd = fixture.root.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_kervan-core"))
        .arg("--cwd")
        .arg(&cwd)
        .env("HOME", &fixture.home)
        .env("USERPROFILE", &fixture.home)
        .env("XDG_RUNTIME_DIR", &fixture.xdg)
        .env_remove("KERVAN_HOME")
        .stdout(Stdio::from(
            std::fs::File::create(fixture.xdg.join("stdout.log")).unwrap(),
        ))
        .stderr(Stdio::from(
            std::fs::File::create(fixture.xdg.join("stderr.log")).unwrap(),
        ))
        .spawn()
        .expect("spawn non-daemon core");
    fixture.child = Some(child);

    let deadline = Instant::now() + BOOT_TIMEOUT;
    while !fixture.socket().exists() {
        assert!(
            Instant::now() < deadline,
            "non-daemon core never bound {}",
            fixture.socket().display()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // The scan happens at startup, so give the announce/mark path the same
    // window the daemon tests use.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let stderr = std::fs::read_to_string(fixture.xdg.join("stderr.log")).unwrap_or_default();
    let stdout = std::fs::read_to_string(fixture.xdg.join("stdout.log")).unwrap_or_default();
    assert!(
        !stderr.contains("previous kervan-core run crashed"),
        "a non-daemon run must not announce; stderr was:\n{stderr}"
    );
    assert!(!stdout.contains("previous kervan-core run crashed"));
    assert!(
        !fixture.crash_dir().join(".reported.json").exists(),
        "a non-daemon run must not mark the artifacts reported"
    );
}

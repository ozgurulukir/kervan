//! Hermetic discovery tests: tempdir-only meta files, no real state root.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::{
    discover_daemons_in, process_alive, select_newest, synthesized_daemon, validate_daemon_meta,
    DaemonInfo,
};

fn scratch() -> PathBuf {
    tempfile::tempdir().unwrap().keep()
}

fn meta(pid: i64, socket: &Path, cwd: &str, started_at: &str) -> serde_json::Value {
    json!({
        "pid": pid,
        "cwd": cwd,
        "session_id": "s",
        "socket": socket.to_string_lossy(),
        "started_at": started_at,
    })
}

#[test]
fn meta_schema_guard_rejects_wrong_types() {
    let good = meta(
        42,
        &PathBuf::from("/x/kervan.sock"),
        "/w",
        "2026-01-01T00:00:00Z",
    );
    let parsed = validate_daemon_meta(&good).expect("well-formed meta");
    assert_eq!(parsed.pid, 42);
    assert_eq!(parsed.cwd, "/w");

    let bad = meta(42, &PathBuf::from("/x/kervan.sock"), "/w", "t");
    // A non-string cwd must fail the guard exactly like a missing file.
    let mut bad = bad;
    bad["cwd"] = json!(123);
    assert!(validate_daemon_meta(&bad).is_none());
    assert!(validate_daemon_meta(&json!({})).is_none());
}

#[cfg(unix)]
#[test]
fn liveness_probe_distinguishes_live_and_dead_pids() {
    assert!(process_alive(std::process::id() as i64));
    assert!(!process_alive(999_999_999));
    assert!(!process_alive(-1));
}

#[cfg(unix)]
#[test]
fn fixed_socket_live_meta_reports_real_pid_and_cwd() {
    let root = scratch();
    let fixed = root.join("kervan.sock");
    std::fs::write(&fixed, b"").unwrap();
    let live = meta(
        std::process::id() as i64,
        &fixed,
        "/live",
        "2026-01-01T00:00:00Z",
    );
    std::fs::write(fixed.with_extension("json"), live.to_string()).unwrap();

    let found = discover_daemons_in(Some(&fixed), None);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].pid, std::process::id() as i64);
    assert_eq!(found[0].cwd, "/live");
}

#[cfg(unix)]
#[test]
fn stale_dead_or_malformed_meta_falls_back_to_synthesized_entry() {
    let root = scratch();
    let fixed = root.join("kervan.sock");
    std::fs::write(&fixed, b"").unwrap();
    let meta_file = fixed.with_extension("json");

    // No meta file at all: the socket itself is the source of truth.
    let found = discover_daemons_in(Some(&fixed), None);
    assert_eq!(found, vec![synthesized_daemon(&fixed)]);

    // A dead pid must not surface its real meta (#917).
    std::fs::write(
        &meta_file,
        meta(999_999_999, &fixed, "/dead", "t").to_string(),
    )
    .unwrap();
    assert_eq!(
        discover_daemons_in(Some(&fixed), None),
        vec![synthesized_daemon(&fixed)]
    );

    // Malformed fields are schema-guarded, not served (#928).
    let mut malformed = meta(std::process::id() as i64, &fixed, "/w", "t");
    malformed["cwd"] = json!(123);
    std::fs::write(&meta_file, malformed.to_string()).unwrap();
    assert_eq!(
        discover_daemons_in(Some(&fixed), None),
        vec![synthesized_daemon(&fixed)]
    );
}

#[cfg(unix)]
#[test]
fn legacy_scan_filters_dead_daemons_and_orders_newest_first() {
    let root = scratch();
    let old = meta(
        999_999_999,
        &root.join("old.sock"),
        "/old",
        "2025-01-01T00:00:00Z",
    );
    let new = meta(
        std::process::id() as i64,
        &root.join("new.sock"),
        "/new",
        "2026-01-01T00:00:00Z",
    );
    std::fs::write(root.join("old.json"), old.to_string()).unwrap();
    std::fs::write(root.join("new.json"), new.to_string()).unwrap();
    std::fs::write(root.join("notes.txt"), "ignored").unwrap();

    let found = discover_daemons_in(None, Some(&root));
    assert_eq!(found.len(), 1, "only the live daemon survives the scan");
    assert_eq!(found[0].cwd, "/new");
}

#[test]
fn select_newest_uses_started_at() {
    let mut daemons = vec![
        DaemonInfo {
            pid: 1,
            cwd: "/1".into(),
            session_id: "s".into(),
            socket: "a".into(),
            started_at: "2025-01-01T00:00:00Z".into(),
        },
        DaemonInfo {
            pid: 2,
            cwd: "/2".into(),
            session_id: "s".into(),
            socket: "b".into(),
            started_at: "2026-01-01T00:00:00Z".into(),
        },
    ];
    assert_eq!(select_newest(&daemons).unwrap().pid, 2);
    daemons.clear();
    assert!(select_newest(&daemons).is_none());
}

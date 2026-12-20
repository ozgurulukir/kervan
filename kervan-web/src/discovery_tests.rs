//! Hermetic discovery tests: tempdir sockets/metas and the live test pid.

use super::*;
use serde_json::json;

fn write_meta(path: &Path, pid: i32, socket: &Path, started_at: &str) {
    fs::write(
        path,
        json!({
            "pid": pid,
            "cwd": "/srv/project",
            "session_id": "session-1",
            "socket": socket.to_string_lossy(),
            "started_at": started_at,
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn meta_schema_guards_every_field() {
    let valid = json!({
        "pid": 42,
        "cwd": "/srv/project",
        "session_id": "session-1",
        "socket": "/run/user/1000/kervan.sock",
        "started_at": "2026-12-20T12:00:00Z",
    });
    let parsed = validate_daemon_meta(&valid).unwrap();
    assert_eq!(parsed.pid, 42);
    assert_eq!(parsed.cwd, "/srv/project");
    assert_eq!(parsed.session_id, "session-1");
    assert_eq!(parsed.socket, Path::new("/run/user/1000/kervan.sock"));

    for bad in [
        json!({"pid": 0, "cwd": "c", "session_id": "s", "socket": "/a", "started_at": "2026-12-20T12:00:00Z"}),
        json!({"pid": 42, "cwd": "", "session_id": "s", "socket": "/a", "started_at": "2026-12-20T12:00:00Z"}),
        json!({"pid": 42, "cwd": "c", "session_id": "s", "socket": "relative.sock", "started_at": "2026-12-20T12:00:00Z"}),
        json!({"pid": 42, "cwd": "c", "session_id": "s", "socket": "/a", "started_at": "not-a-date"}),
        json!({"pid": "42", "cwd": "c", "session_id": "s", "socket": "/a", "started_at": "2026-12-20T12:00:00Z"}),
        json!({"cwd": "c", "session_id": "s", "socket": "/a", "started_at": "2026-12-20T12:00:00Z"}),
    ] {
        assert_eq!(validate_daemon_meta(&bad), None, "{bad}");
    }
}

#[test]
fn fixed_socket_prefers_a_live_meta_and_synthesizes_on_staleness() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan.sock");
    fs::write(&socket, b"").unwrap();
    let meta = meta_path_for(&socket);
    assert_eq!(meta, dir.path().join("kervan.json"));

    write_meta(
        &meta,
        std::process::id() as i32,
        &socket,
        "2026-12-20T12:00:00Z",
    );
    let found = discover_in(Some(&socket), None);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].pid, std::process::id() as i32);
    assert_eq!(found[0].session_id, "session-1");

    // A dead pid is as stale as a missing meta: never serve it as alive.
    write_meta(&meta, i32::MAX, &socket, "2026-12-20T12:00:00Z");
    let synthesized = discover_in(Some(&socket), None);
    assert_eq!(synthesized.len(), 1);
    assert_eq!(synthesized[0].pid, -1);
    assert_eq!(synthesized[0].socket, socket);

    fs::remove_file(&meta).unwrap();
    assert_eq!(discover_in(Some(&socket), None)[0].pid, -1);
}

#[test]
fn a_missing_fixed_socket_falls_back_to_the_meta_directory() {
    let dir = tempfile::tempdir().unwrap();
    let missing_fixed = dir.path().join("absent.sock");
    let scan = dir.path().join("metas");
    fs::create_dir_all(&scan).unwrap();
    let first_socket = dir.path().join("first.sock");
    let second_socket = dir.path().join("second.sock");
    fs::write(&first_socket, b"").unwrap();
    fs::write(&second_socket, b"").unwrap();
    write_meta(
        &scan.join("a.json"),
        std::process::id() as i32,
        &first_socket,
        "2026-12-20T10:00:00Z",
    );
    write_meta(
        &scan.join("b.json"),
        std::process::id() as i32,
        &second_socket,
        "2026-12-20T11:00:00Z",
    );

    let found = discover_in(Some(&missing_fixed), Some(&scan));
    assert_eq!(found.len(), 2);
    assert_eq!(newest_daemon(&found).unwrap().socket, second_socket);

    // Dead and malformed entries never enter the list.
    write_meta(
        &scan.join("c.json"),
        i32::MAX,
        &second_socket,
        "2026-12-21T00:00:00Z",
    );
    fs::write(scan.join("broken.json"), "not json").unwrap();
    assert_eq!(discover_in(None, Some(&scan)).len(), 2);
}

#[test]
fn duplicate_metas_are_collapsed_by_pid_and_socket() {
    let dir = tempfile::tempdir().unwrap();
    let scan = dir.path().join("metas");
    fs::create_dir_all(&scan).unwrap();
    let socket = dir.path().join("kervan.sock");
    fs::write(&socket, b"").unwrap();
    write_meta(
        &scan.join("a.json"),
        std::process::id() as i32,
        &socket,
        "2026-12-20T12:00:00Z",
    );
    write_meta(
        &scan.join("b.json"),
        std::process::id() as i32,
        &socket,
        "2026-12-20T12:00:00Z",
    );
    assert_eq!(discover_in(None, Some(&scan)).len(), 1);
    assert!(newest_daemon(&[]).is_none());
}

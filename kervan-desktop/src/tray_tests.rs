use super::*;

#[test]
fn status_label_reports_disconnected_by_default() {
    assert_eq!(
        status_label(&DaemonStatus::default()),
        "Daemon not connected"
    );
}

#[test]
fn status_label_names_the_daemon_pid_when_connected() {
    let with_pid = DaemonStatus {
        connected: true,
        pid: Some(4242),
        ..DaemonStatus::default()
    };
    assert_eq!(status_label(&with_pid), "Daemon connected (pid 4242)");

    let without_pid = DaemonStatus {
        connected: true,
        ..DaemonStatus::default()
    };
    assert_eq!(status_label(&without_pid), "Daemon connected");
}

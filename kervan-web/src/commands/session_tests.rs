//! Tests for the per-connection navigation state.

use super::{GatewaySessionState, SessionView, StateUpdate};

#[test]
fn a_new_connection_starts_at_home() {
    let state = GatewaySessionState::default();
    assert_eq!(state.current_session_id, "home");
    assert_eq!(state.last_project_id, None);
    assert_eq!(state.last_project_session, None);
    assert_eq!(state.back_target(), None);
}

#[test]
fn switching_projects_remembers_the_session_we_left() {
    let mut state = GatewaySessionState::new("cwd-p1");
    state.apply(StateUpdate::SwitchProject {
        project_id: "p2".to_owned(),
        session_id: "cwd-p2".to_owned(),
    });
    assert_eq!(state.current_session_id, "cwd-p2");
    assert_eq!(state.last_project_id.as_deref(), Some("p2"));
    assert_eq!(state.last_project_session.as_deref(), Some("cwd-p1"));
    assert_eq!(state.back_target(), Some("p2"));
}

#[test]
fn switching_from_home_keeps_the_previous_project() {
    let mut state = GatewaySessionState::new("home");
    state.last_project_session = Some("cwd-p1".to_owned());
    state.last_project_id = Some("p1".to_owned());
    state.apply(StateUpdate::SwitchProject {
        project_id: "p2".to_owned(),
        session_id: "cwd-p2".to_owned(),
    });
    assert_eq!(state.last_project_session.as_deref(), Some("cwd-p1"));
}

#[test]
fn home_remembers_the_project_session_and_back_finds_it() {
    let mut state = GatewaySessionState::new("cwd-p1");
    state.last_project_id = Some("p1".to_owned());
    state.apply(StateUpdate::Home {
        previous_session: "cwd-p1".to_owned(),
    });
    assert_eq!(state.current_session_id, "home");
    assert_eq!(state.last_project_session.as_deref(), Some("cwd-p1"));
    assert_eq!(
        state.back_target(),
        Some("p1"),
        "/back keeps the project id"
    );
}

#[test]
fn a_view_is_a_snapshot_not_a_handle() {
    let state = GatewaySessionState::new("home");
    let mut view: SessionView = state.view();
    view.current_session_id = "tampered".to_owned();
    view.last_project_id = Some("forged".to_owned());
    assert_eq!(state.current_session_id, "home");
    assert_eq!(state.last_project_id, None);
}

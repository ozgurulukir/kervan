//! Per-connection navigation state for the web slash-command interceptor.
//!
//! Ported from the `GatewaySessionState` contract in
//! `ts-ipc/gateway/commandBridge.ts` and the `/projects`, `/home`, `/back`
//! transitions in `ts-ipc/gateway/commands/projects.ts`. A gateway builds a
//! fresh bridge per dispatch, so this object is held once per WebSocket and
//! threaded through every call — otherwise navigation state is lost between
//! `/projects`, `/home` and `/back`.

/// The three fields the command bridge reads and writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionView {
    pub last_project_session: Option<String>,
    pub last_project_id: Option<String>,
    pub current_session_id: String,
}

/// A state transition produced by a command dispatch and applied by the
/// interceptor. Keeping transitions as data means the interceptor never holds
/// a lock or mutable borrow across the async dispatch call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateUpdate {
    /// `/projects <id>` / `focus` / `/back`: remember where we came from,
    /// then move to the resolved project session.
    SwitchProject {
        project_id: String,
        session_id: String,
    },
    /// `/home`: remember the project session we left and return to HQ.
    Home { previous_session: String },
}

/// One connection's mutable navigation state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewaySessionState {
    pub last_project_session: Option<String>,
    pub last_project_id: Option<String>,
    pub current_session_id: String,
}

impl Default for GatewaySessionState {
    fn default() -> Self {
        Self::new("home")
    }
}

impl GatewaySessionState {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            last_project_session: None,
            last_project_id: None,
            current_session_id: session_id.into(),
        }
    }

    /// An owned snapshot for the dispatch seam. Mutating the snapshot cannot
    /// change the connection's state; only [`Self::apply`] can.
    pub fn view(&self) -> SessionView {
        SessionView {
            last_project_session: self.last_project_session.clone(),
            last_project_id: self.last_project_id.clone(),
            current_session_id: self.current_session_id.clone(),
        }
    }

    /// Apply a command's navigation transition synchronously, after its await
    /// has completed and with no guard held.
    pub fn apply(&mut self, update: StateUpdate) {
        match update {
            StateUpdate::SwitchProject {
                project_id,
                session_id,
            } => {
                if self.current_session_id != "home" {
                    self.last_project_session = Some(self.current_session_id.clone());
                }
                self.last_project_id = Some(project_id);
                self.current_session_id = session_id;
            }
            StateUpdate::Home { previous_session } => {
                self.last_project_session = Some(previous_session);
                self.current_session_id = "home".to_owned();
            }
        }
    }

    /// The target `/back` would switch to, or `None` when there is nowhere to
    /// go back to. Mirrors the bridge's `lastProjectId ?? lastProjectSession`.
    pub fn back_target(&self) -> Option<&str> {
        self.last_project_id
            .as_deref()
            .or(self.last_project_session.as_deref())
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;

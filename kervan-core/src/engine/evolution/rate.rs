//! Session-scoped trajectory rating (#1052): types and the blocking
//! store rewrite behind `EvolutionEngine::rate_last_trajectory`.

use super::{Trajectory, TrajectoryRating};
use serde::Serialize;
use std::path::Path;

/// The trajectory a rating landed on (#1052): returned so the operator
/// surface can name what was rated instead of asserting success.
#[derive(Clone, Debug, Serialize)]
pub struct RatedTrajectory {
    pub id: String,
    pub timestamp: String,
    pub session_id: Option<String>,
}

/// Why a rating could not be recorded (#1052). Every variant is
/// operator-visible: the RPC relays the message instead of a constant
/// success, so a lost rating is never reported as recorded.
#[derive(Clone, Debug)]
pub enum EvolutionError {
    /// Scoped rating found no trajectory for the caller's session.
    NoTrajectoryForSession(String),
    /// Unscoped rating against an empty or missing store.
    EmptyStore,
    /// The store has lines but none parse as a trajectory.
    UnparsableStore,
    /// Read/write failure on the trajectory store.
    Io(String),
    /// The blocking rewrite task itself failed.
    TaskFailed(String),
}

impl std::fmt::Display for EvolutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EvolutionError::NoTrajectoryForSession(session_id) => write!(
                f,
                "no trajectory to rate in this session ({session_id}) — nothing has completed in this session yet"
            ),
            EvolutionError::EmptyStore => {
                write!(f, "no trajectory to rate — the trajectory store is empty")
            }
            EvolutionError::UnparsableStore => write!(
                f,
                "no trajectory to rate — no readable trajectory records in the store"
            ),
            EvolutionError::Io(e) | EvolutionError::TaskFailed(e) => {
                write!(f, "could not record rating: {e}")
            }
        }
    }
}

impl std::error::Error for EvolutionError {}

/// Blocking body of `EvolutionEngine::rate_last_trajectory`: find the
/// most recent parseable trajectory matching `session_id` (`None` =
/// any session), stamp the rating, rewrite the store. Unparsable lines
/// are skipped (legacy-corrupt rows never block a rating); a scoped
/// miss is an error, never a silent fall-through to another session's
/// turn (#1052).
pub(super) fn rate_last_trajectory_blocking(
    traj_path: &Path,
    session_id: Option<&str>,
    rating: TrajectoryRating,
) -> Result<RatedTrajectory, EvolutionError> {
    let content = match std::fs::read_to_string(traj_path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(match session_id {
                Some(sid) => EvolutionError::NoTrajectoryForSession(sid.to_string()),
                None => EvolutionError::EmptyStore,
            });
        }
        Err(e) => {
            return Err(EvolutionError::Io(format!(
                "could not read {}: {e}",
                traj_path.display()
            )))
        }
    };
    let mut lines: Vec<String> = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_string())
        .collect();
    if lines.is_empty() {
        return Err(match session_id {
            Some(sid) => EvolutionError::NoTrajectoryForSession(sid.to_string()),
            None => EvolutionError::EmptyStore,
        });
    }

    for idx in (0..lines.len()).rev() {
        let Ok(mut traj) = serde_json::from_str::<Trajectory>(&lines[idx]) else {
            continue;
        };
        if let Some(sid) = session_id {
            if traj.session_id.as_deref() != Some(sid) {
                continue;
            }
        }
        traj.user_rating = Some(rating);
        let updated = serde_json::to_string(&traj).map_err(|e| {
            EvolutionError::Io(format!("could not serialize rated trajectory: {e}"))
        })?;
        lines[idx] = updated;
        std::fs::write(traj_path, lines.join("\n") + "\n").map_err(|e| {
            EvolutionError::Io(format!("could not update {}: {e}", traj_path.display()))
        })?;
        return Ok(RatedTrajectory {
            id: traj.id,
            timestamp: traj.timestamp,
            session_id: traj.session_id,
        });
    }

    Err(match session_id {
        Some(sid) => EvolutionError::NoTrajectoryForSession(sid.to_string()),
        None => EvolutionError::UnparsableStore,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{
        EvolutionEngine, Trajectory, TrajectoryAction, TrajectoryOutcome, TRAJECTORY_FILE,
    };
    use super::EvolutionError;
    use crate::engine::evolution::TrajectoryRating;

    fn test_engine() -> (EvolutionEngine, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("kervan-evo-rate-{}", uuid::Uuid::new_v4()));
        (EvolutionEngine::with_base_dir(base.clone()), base)
    }

    fn rated_traj(prompt: &str, session_id: Option<&str>) -> Trajectory {
        Trajectory {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            cwd: "/tmp".to_string(),
            user_prompt: prompt.to_string(),
            assistant_actions: vec![TrajectoryAction {
                tool_name: "Bash".to_string(),
                input_summary: "echo hi".to_string(),
                output_summary: "ok".to_string(),
                is_error: false,
            }],
            outcome: TrajectoryOutcome::Aborted,
            tool_count: 1,
            duration_ms: 42,
            user_rating: None,
            schema_version: super::super::TRAJECTORY_SCHEMA_VERSION,
            agent_label: None,
            parent_turn_id: None,
            session_id: session_id.map(str::to_string),
            team_id: None,
            task_id: None,
        }
    }

    /// (#1052) A scoped rating stamps only the caller's session turn,
    /// even when another session wrote later.
    #[tokio::test]
    async fn rate_scopes_to_caller_session() {
        let (engine, base) = test_engine();

        let a1 = rated_traj("session A turn", Some("session-a"));
        let a1_id = a1.id.clone();
        let b1 = rated_traj("session B turn", Some("session-b"));
        let b1_id = b1.id.clone();
        engine.record_trajectory(a1).await;
        engine.record_trajectory(b1).await;

        let rated = engine
            .rate_last_trajectory(Some("session-a"), TrajectoryRating::Good)
            .await
            .unwrap();
        assert_eq!(rated.id, a1_id);
        assert_eq!(rated.session_id.as_deref(), Some("session-a"));

        let content = std::fs::read_to_string(base.join(TRAJECTORY_FILE)).unwrap();
        let by_id: std::collections::HashMap<String, Trajectory> = content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let t: Trajectory = serde_json::from_str(l).unwrap();
                (t.id.clone(), t)
            })
            .collect();
        assert!(matches!(
            by_id[&a1_id].user_rating,
            Some(TrajectoryRating::Good)
        ));
        assert!(by_id[&b1_id].user_rating.is_none());
        let _ = std::fs::remove_dir_all(base);
    }

    /// (#1052) Scoped rating against an empty store is a typed error
    /// naming the session, never a silent success.
    #[tokio::test]
    async fn rate_scoped_empty_store_errors() {
        let (engine, base) = test_engine();
        let err = engine
            .rate_last_trajectory(Some("session-a"), TrajectoryRating::Good)
            .await
            .unwrap_err();
        assert!(matches!(err, EvolutionError::NoTrajectoryForSession(_)));
        assert!(
            err.to_string()
                .contains("no trajectory to rate in this session"),
            "unexpected error text: {err}"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// (#1052) Unscoped rating against an empty store errors too.
    #[tokio::test]
    async fn rate_unscoped_empty_store_errors() {
        let (engine, base) = test_engine();
        let err = engine
            .rate_last_trajectory(None, TrajectoryRating::Good)
            .await
            .unwrap_err();
        assert!(matches!(err, EvolutionError::EmptyStore));
        let _ = std::fs::remove_dir_all(base);
    }

    /// (#1052) A store that cannot be read surfaces as an error, not a
    /// logged-and-lost rating. The store path is replaced with a
    /// directory so the read fails deterministically.
    #[tokio::test]
    async fn rate_unreadable_store_surfaces() {
        let (engine, base) = test_engine();
        engine
            .record_trajectory(rated_traj("doomed rating", None))
            .await;
        let traj_path = base.join(TRAJECTORY_FILE);
        std::fs::remove_file(&traj_path).unwrap();
        std::fs::create_dir(&traj_path).unwrap();

        let err = engine
            .rate_last_trajectory(None, TrajectoryRating::Good)
            .await
            .unwrap_err();
        assert!(
            matches!(err, EvolutionError::Io(_)),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(base);
    }
}

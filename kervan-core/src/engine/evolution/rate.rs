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
/// turn (#1052). `store_lock` serializes the read-modify-write against
/// concurrent append/compact so neither side loses an update (#1073);
/// the rewrite goes through `fs_atomic::write_atomic` so a crash cannot
/// leave a truncated store (#1186). A scoped rating against a store with
/// no parseable line at all is `UnparsableStore`, not a scoped miss (#1071).
pub(super) fn rate_last_trajectory_blocking(
    traj_path: &Path,
    session_id: Option<&str>,
    rating: TrajectoryRating,
    store_lock: &std::sync::Mutex<()>,
) -> Result<RatedTrajectory, EvolutionError> {
    let _guard = store_lock.lock().unwrap_or_else(|e| e.into_inner());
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

    let mut any_parseable = false;
    for idx in (0..lines.len()).rev() {
        let Ok(mut traj) = serde_json::from_str::<Trajectory>(&lines[idx]) else {
            continue;
        };
        any_parseable = true;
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
        crate::fs_atomic::write_atomic(traj_path, (lines.join("\n") + "\n").as_bytes()).map_err(
            |e| EvolutionError::Io(format!("could not update {}: {e}", traj_path.display())),
        )?;
        return Ok(RatedTrajectory {
            id: traj.id,
            timestamp: traj.timestamp,
            session_id: traj.session_id,
        });
    }

    // No parseable line at all is a corrupt store, whatever the scope:
    // telling the operator "nothing completed in this session yet" for
    // a store that simply cannot be read sends them hunting the wrong
    // problem (#1071).
    if !any_parseable {
        return Err(EvolutionError::UnparsableStore);
    }
    Err(match session_id {
        Some(sid) => EvolutionError::NoTrajectoryForSession(sid.to_string()),
        None => EvolutionError::UnparsableStore,
    })
}

#[cfg(test)]
mod tests;

//! Operator-facing skill-candidate listing (#1053): newest-first
//! summaries joined with each candidate's source-trajectory rating.

use super::{load_candidates_newest_first, Trajectory, TrajectoryRating, TRAJECTORY_FILE};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;

/// One pending skill candidate as the operator surfaces show it
/// (#1053). `rating` is the user rating on the candidate's source
/// trajectory (`"good"` / `"bad"` / `"neutral"`), or `None` when that
/// trajectory is unrated or no longer in the store.
#[derive(Clone, Debug, Serialize)]
pub struct SkillCandidateSummary {
    pub name: String,
    pub created_at: String,
    pub source_trajectory_id: String,
    pub rating: Option<String>,
}

fn rating_label(rating: &TrajectoryRating) -> &'static str {
    match rating {
        TrajectoryRating::Good => "good",
        TrajectoryRating::Bad => "bad",
        TrajectoryRating::Neutral => "neutral",
    }
}

/// Blocking body of `EvolutionEngine::list_candidate_summaries`.
/// Returns the newest `limit` summaries plus the total pending count
/// (before limiting), so surfaces can show "N pending, cap 200".
pub(super) fn list_candidate_summaries_blocking(
    base_dir: &Path,
    limit: usize,
) -> (Vec<SkillCandidateSummary>, usize) {
    let loaded = load_candidates_newest_first(&base_dir.join("candidates"));
    let total = loaded.len();

    let traj_path = base_dir.join(TRAJECTORY_FILE);
    let mut ratings: HashMap<String, String> = HashMap::new();
    if let Ok(content) = std::fs::read_to_string(&traj_path) {
        for line in content.lines().filter(|l| !l.trim().is_empty()) {
            if let Ok(traj) = serde_json::from_str::<Trajectory>(line) {
                if let Some(rating) = &traj.user_rating {
                    ratings.insert(traj.id, rating_label(rating).to_string());
                }
            }
        }
    }

    let candidates = loaded
        .into_iter()
        .take(limit)
        .map(|(candidate, _)| SkillCandidateSummary {
            rating: ratings.get(&candidate.source_trajectory_id).cloned(),
            name: candidate.name,
            created_at: candidate.created_at,
            source_trajectory_id: candidate.source_trajectory_id,
        })
        .collect();
    (candidates, total)
}

#[cfg(test)]
mod tests {
    use super::super::{
        EvolutionEngine, SkillCandidate, Trajectory, TrajectoryAction, TrajectoryOutcome,
    };

    fn test_engine() -> (EvolutionEngine, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("kervan-evo-cand-{}", uuid::Uuid::new_v4()));
        (EvolutionEngine::with_base_dir(base.clone()), base)
    }

    fn traj_with_id(id: &str, rating: Option<super::super::TrajectoryRating>) -> Trajectory {
        Trajectory {
            id: id.to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            cwd: "/tmp".to_string(),
            user_prompt: "candidate source".to_string(),
            assistant_actions: vec![TrajectoryAction {
                tool_name: "Bash".to_string(),
                input_summary: "echo hi".to_string(),
                output_summary: "ok".to_string(),
                is_error: false,
            }],
            outcome: TrajectoryOutcome::Aborted,
            tool_count: 1,
            duration_ms: 42,
            user_rating: rating,
            schema_version: super::super::TRAJECTORY_SCHEMA_VERSION,
            agent_label: None,
            parent_turn_id: None,
            session_id: None,
            team_id: None,
            task_id: None,
        }
    }

    fn candidate(name: &str, source_id: &str, created_at: &str) -> SkillCandidate {
        SkillCandidate {
            name: name.to_string(),
            description: "desc".to_string(),
            trigger_pattern: "trigger".to_string(),
            procedure: "steps".to_string(),
            source_trajectory_id: source_id.to_string(),
            created_at: created_at.to_string(),
        }
    }

    /// (#1053) Summaries join each candidate with its source
    /// trajectory's rating; unrated/missing sources stay `None`, and
    /// the total counts every pending candidate before limiting.
    #[tokio::test]
    async fn summaries_join_source_ratings_and_count_total() {
        let (engine, base) = test_engine();
        engine
            .record_trajectory(traj_with_id(
                "traj-rated",
                Some(super::super::TrajectoryRating::Good),
            ))
            .await;
        engine
            .record_trajectory(traj_with_id("traj-unrated", None))
            .await;

        let candidates_dir = base.join("candidates");
        std::fs::create_dir_all(&candidates_dir).unwrap();
        for (name, source, created) in [
            ("newest-rated", "traj-rated", "2026-12-11T10:00:00Z"),
            ("older-unrated", "traj-unrated", "2026-12-10T10:00:00Z"),
            ("orphan", "traj-gone", "2026-12-09T10:00:00Z"),
        ] {
            let c = candidate(name, source, created);
            std::fs::write(
                candidates_dir.join(format!("{name}.json")),
                serde_json::to_string(&c).unwrap(),
            )
            .unwrap();
        }

        let (summaries, total) = engine.list_candidate_summaries(3).await;
        assert_eq!(total, 3);
        assert_eq!(summaries.len(), 3);
        assert_eq!(summaries[0].name, "newest-rated");
        assert_eq!(summaries[0].rating.as_deref(), Some("good"));
        assert_eq!(summaries[1].name, "older-unrated");
        assert_eq!(summaries[1].rating, None);
        // The orphan candidate's source trajectory is gone: its rating
        // stays None rather than borrowing a neighbour's (#1071).
        assert_eq!(summaries[2].name, "orphan");
        assert_eq!(summaries[2].rating, None);
        let _ = std::fs::remove_dir_all(base);
    }

    /// (#1053) An empty candidate store lists nothing and totals zero.
    #[tokio::test]
    async fn summaries_empty_store_is_empty() {
        let (engine, base) = test_engine();
        let (summaries, total) = engine.list_candidate_summaries(20).await;
        assert!(summaries.is_empty());
        assert_eq!(total, 0);
        let _ = std::fs::remove_dir_all(base);
    }
}

//! 24D D1c-i: real [`FixtureDispatcher`] backed by the team executor.
//!
//! Bridges the deterministic fixture loop (`super::fixture`) to the real
//! single-agent execution path: each fixture run is expressed as a ONE-agent
//! [`AgentTeam`] and executed synchronously via [`TeamExecutor::execute`].
//!
//! Mapping decisions (recon-driven):
//! - The team spec type is [`AgentTeam`] (there is no `TeamSpec` in this
//!   tree). One [`SubAgent`] carries the rendered prompt.
//! - Toolbelt: neither `AgentTeam` nor `SubAgent` has a tool-allowlist field,
//!   so the team layer cannot express one. Per the [`FixtureDispatcher`]
//!   contract this is correct — toolbelt enforcement stays on the loop side;
//!   no fields were invented here.
//! - Budget: `BudgetCap.max_tokens` → `TeamBudget.max_tokens` and
//!   `BudgetCap.max_cost_usd` → `TeamBudget.max_cost_usd` (the team layer
//!   enforces both natively via `AgentTeam::is_budget_exceeded`).
//!   `BudgetCap.max_hops` is cycle governance and stays loop-side.
//!   `max_time_secs` is left `None` (no cap exists on `BudgetCap`; do not
//!   invent one). A post-hoc cost-cap warn is kept as belt-and-braces since
//!   executor-side enforcement granularity is per-agent.
//! - Model: `SubAgent` has no model field; the executor's default model
//!   applies (no override — as required).
//! - `run_id` becomes the sub-agent id (correlation) and is mirrored into
//!   agent metadata together with the fixture id.
//! - Blocking: `TeamExecutor::execute` is `async` while [`FixtureDispatcher`]
//!   is a sync seam. Inside a tokio runtime (the daemon drives the fixture
//!   tick from its multi-thread scheduler) we use `block_in_place` +
//!   `Handle::block_on`; outside any runtime (unit tests, CLI callers) a
//!   throwaway multi-thread runtime blocks on the future. `block_in_place`
//!   requires the multi-thread flavor the daemon already runs.
//!
//! v1: the startup `context_fn` supplies an empty inbox (mesh-lifetime decoupling);
//! `TeamDispatcher` holds the daemon executor `Arc` for the process lifetime; no mesh dispatch in v1.

use std::sync::Arc;

use super::fixture::{FixtureDispatcher, FixtureRunOutcome, FixtureSpec};
use super::team::executor::{TeamExecutor, TeamResult};
use super::team::types::{AgentTeam, SubAgent, TeamBudget};

/// Summary length cap: first 200 chars of the final message or error.
const SUMMARY_MAX_CHARS: usize = 200;

/// Clamp a summary to [`SUMMARY_MAX_CHARS`] on char boundaries (no panics on
/// multi-byte UTF-8).
fn clamp_summary(text: &str) -> String {
    text.chars().take(SUMMARY_MAX_CHARS).collect()
}

/// Real dispatcher: turns each fixture run into a one-agent team executed by
/// the shared [`TeamExecutor`]. Construct with the same executor instance the
/// rest of the daemon uses (`TeamDispatcher::new(Arc<TeamExecutor>)`) —
/// `TeamExecutor::new` needs API client/tools/kit, so only the `Arc` handle
/// is taken here.
pub struct TeamDispatcher {
    executor: Arc<TeamExecutor>,
}

impl TeamDispatcher {
    /// Wrap an existing team executor.
    pub fn new(executor: Arc<TeamExecutor>) -> Self {
        Self { executor }
    }
}

/// Build the one-agent [`AgentTeam`] for one fixture run. Pure so the field
/// mapping is unit-testable without an executor.
pub fn build_team_spec(spec: &FixtureSpec, prompt: &str, run_id: &str) -> AgentTeam {
    let mut agent = SubAgent::new(run_id, prompt);
    agent.name = format!("fixture:{}", spec.id);
    agent
        .metadata
        .insert("fixture_id".to_string(), spec.id.clone());
    agent
        .metadata
        .insert("fixture_run_id".to_string(), run_id.to_string());

    let mut team = AgentTeam::new(
        format!("fixture-{}", spec.id),
        format!("fixture '{}' run {run_id}", spec.id),
    );
    team.add_agent(agent);
    if spec.budget.max_tokens.is_some() || spec.budget.max_cost_usd.is_some() {
        team.budget = Some(TeamBudget {
            max_cost_usd: spec.budget.max_cost_usd,
            max_tokens: spec.budget.max_tokens,
            max_time_secs: None, // no time cap on BudgetCap; do not invent one
        });
    }
    team
}

/// Map a [`TeamResult`] to a [`FixtureRunOutcome`]. Pure; `cost_cap` is the
/// fixture's `budget.max_cost_usd` re-checked post-hoc (warn + summary note)
/// on top of the team layer's native enforcement.
pub fn outcome_from_team_result(result: &TeamResult, cost_cap: Option<f64>) -> FixtureRunOutcome {
    let tokens_used: u64 = result.team.agents.iter().map(|a| a.tokens_used).sum();
    let cost_usd: f64 = result.team.agents.iter().map(|a| a.cost_usd).sum();

    let base_summary = if result.success {
        // Final message of the (single) agent; fall back to the team-level
        // error if the agent reported none.
        result
            .team
            .agents
            .iter()
            .find_map(|a| a.result.as_deref())
            .map(str::to_string)
            .or_else(|| result.error.clone())
            .unwrap_or_else(|| "team completed without agent output".to_string())
    } else {
        // Prefer the agent's own error, then the team-level error.
        result
            .team
            .agents
            .iter()
            .find_map(|a| a.error.as_deref())
            .map(str::to_string)
            .or_else(|| result.error.clone())
            .unwrap_or_else(|| "team execution failed".to_string())
    };
    let mut summary = clamp_summary(&base_summary);

    if let Some(cap) = cost_cap {
        if cost_usd > cap {
            eprintln!(
                "[fixture-dispatch] WARN cost cap exceeded: ${cost_usd:.4} > ${cap:.4} (team {})",
                result.team.id
            );
            summary.push_str(&format!(" [cost cap exceeded: ${cost_usd:.4} > ${cap:.4}]"));
        }
    }

    FixtureRunOutcome {
        ok: result.success,
        tokens_used,
        cost_usd,
        duration_ms: result.duration_ms,
        summary,
    }
}

/// Await the async executor from this sync seam. See module docs for why the
/// in-runtime path uses `block_in_place`. `TeamExecutor::execute` returns a
/// bare [`TeamResult`]; only runtime bootstrap can fail here.
fn block_on_execute(
    executor: &TeamExecutor,
    team: AgentTeam,
) -> std::result::Result<TeamResult, String> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Ok(tokio::task::block_in_place(|| {
            handle.block_on(executor.execute(team))
        })),
        Err(_) => tokio::runtime::Runtime::new()
            .map_err(|e| format!("runtime bootstrap failed: {e}"))
            .map(|rt| rt.block_on(executor.execute(team))),
    }
}

impl FixtureDispatcher for TeamDispatcher {
    fn dispatch(
        &self,
        spec: &FixtureSpec,
        rendered_prompt: String,
        run_id: &str,
    ) -> FixtureRunOutcome {
        eprintln!("[fixture-dispatch] firing {} (run {})", spec.id, run_id);
        let team = build_team_spec(spec, &rendered_prompt, run_id);
        match block_on_execute(&self.executor, team) {
            Ok(result) => {
                let outcome = outcome_from_team_result(&result, spec.budget.max_cost_usd);
                eprintln!(
                    "[fixture-dispatch] done {} (run {}): ok={} tokens={} cost=${:.4} dur={}ms summary={}",
                    spec.id, run_id, outcome.ok, outcome.tokens_used, outcome.cost_usd,
                    outcome.duration_ms, outcome.summary
                );
                outcome
            }
            Err(err) => {
                eprintln!(
                    "[fixture-dispatch] error {} (run {}): {err}",
                    spec.id, run_id
                );
                FixtureRunOutcome {
                    ok: false,
                    tokens_used: 0,
                    cost_usd: 0.0,
                    duration_ms: 0,
                    summary: clamp_summary(&err),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::fixture::BudgetCap;

    fn spec_with_budget(budget: BudgetCap) -> FixtureSpec {
        FixtureSpec {
            id: "morning-brief".to_string(),
            schedule: None,
            trigger: None,
            toolbelt: vec!["read".to_string(), "grep".to_string()],
            template: "hello".to_string(),
            budget,
            output_contract: None,
        }
    }

    #[test]
    fn build_team_spec_maps_fields() {
        let spec = spec_with_budget(BudgetCap {
            max_tokens: Some(1234),
            max_cost_usd: Some(0.25),
            ..BudgetCap::default()
        });
        let team = build_team_spec(&spec, "rendered prompt", "morning-brief:1700");

        assert_eq!(team.id, "fixture-morning-brief");
        assert_eq!(team.agents.len(), 1);
        let agent = &team.agents[0];
        assert_eq!(agent.id, "morning-brief:1700"); // run_id is the agent id
        assert_eq!(agent.prompt, "rendered prompt");
        assert_eq!(agent.name, "fixture:morning-brief");
        assert_eq!(
            agent.metadata.get("fixture_id").map(String::as_str),
            Some("morning-brief")
        );
        assert_eq!(
            agent.metadata.get("fixture_run_id").map(String::as_str),
            Some("morning-brief:1700")
        );
        assert!(team.task.contains("morning-brief"));
        assert!(team.task.contains("1700"));
    }

    #[test]
    fn build_team_spec_maps_budget_caps() {
        let spec = spec_with_budget(BudgetCap {
            max_tokens: Some(500),
            max_cost_usd: Some(0.1),
            ..BudgetCap::default()
        });
        let team = build_team_spec(&spec, "p", "r1");
        let budget = team.budget.expect("budget must be set when caps exist");
        assert_eq!(budget.max_tokens, Some(500));
        assert_eq!(budget.max_cost_usd, Some(0.1));
        assert_eq!(budget.max_time_secs, None); // never invent a time cap
    }

    #[test]
    fn build_team_spec_omits_budget_when_uncapped() {
        let spec = spec_with_budget(BudgetCap::default());
        let team = build_team_spec(&spec, "p", "r1");
        assert!(team.budget.is_none());
    }

    fn result_with_one_agent(success: bool, tokens: u64, cost: f64, error: &str) -> TeamResult {
        let mut team = AgentTeam::new("fixture-t", "task");
        let mut agent = SubAgent::new("a1", "prompt");
        if success {
            agent.complete(format!("{}x{}", "final message ", tokens), tokens, cost);
        } else {
            agent.fail(error.to_string());
        }
        team.add_agent(agent);
        team.calculate_totals();
        TeamResult {
            team,
            success,
            error: if error.is_empty() {
                None
            } else {
                Some(error.to_string())
            },
            duration_ms: 42,
        }
    }

    #[test]
    fn outcome_maps_success_usage_and_summary() {
        let result = result_with_one_agent(true, 321, 0.02, "");
        let outcome = outcome_from_team_result(&result, None);
        assert!(outcome.ok);
        assert_eq!(outcome.tokens_used, 321);
        assert!((outcome.cost_usd - 0.02).abs() < f64::EPSILON);
        assert_eq!(outcome.duration_ms, 42);
        assert!(outcome.summary.starts_with("final message "));
    }

    #[test]
    fn outcome_truncates_summary_to_200_chars() {
        let mut team = AgentTeam::new("fixture-t", "task");
        let mut agent = SubAgent::new("a1", "prompt");
        agent.complete("héllo wörld — ".repeat(400), 10, 0.0);
        team.add_agent(agent);
        team.calculate_totals();
        let result = TeamResult {
            team,
            success: true,
            error: None,
            duration_ms: 1,
        };
        let outcome = outcome_from_team_result(&result, None);
        assert_eq!(outcome.summary.chars().count(), SUMMARY_MAX_CHARS);
    }

    #[test]
    fn outcome_maps_failure_to_error_summary() {
        let result = result_with_one_agent(false, 0, 0.0, "model 429: rate limited");
        let outcome = outcome_from_team_result(&result, None);
        assert!(!outcome.ok);
        assert_eq!(outcome.tokens_used, 0);
        assert_eq!(outcome.summary, "model 429: rate limited");
    }

    #[test]
    fn outcome_prefers_agent_error_over_team_error() {
        let mut team = AgentTeam::new("fixture-t", "task");
        let mut agent = SubAgent::new("a1", "prompt");
        agent.fail("agent-level failure".to_string());
        team.add_agent(agent);
        team.calculate_totals();
        let result = TeamResult {
            team,
            success: false,
            error: Some("team-level failure".to_string()),
            duration_ms: 5,
        };
        let outcome = outcome_from_team_result(&result, None);
        assert_eq!(outcome.summary, "agent-level failure");
    }

    #[test]
    fn outcome_flags_cost_cap_exceeded_in_summary() {
        let result = result_with_one_agent(true, 100, 0.5, "");
        let outcome = outcome_from_team_result(&result, Some(0.1));
        assert!(outcome.ok); // cap breach is reported, not fabricated as failure
        assert!(outcome
            .summary
            .contains("cost cap exceeded: $0.5000 > $0.1000"));
    }

    #[test]
    fn outcome_no_flag_when_under_cap() {
        let result = result_with_one_agent(true, 100, 0.05, "");
        let outcome = outcome_from_team_result(&result, Some(0.1));
        assert!(!outcome.summary.contains("cost cap exceeded"));
    }
}

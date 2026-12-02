//! 24D D1c-i: real [`FixtureDispatcher`] backed by the team executor.
//!
//! Bridges the deterministic fixture loop (`super::fixture`) to the real
//! single-agent execution path: each fixture run is expressed as a ONE-agent
//! [`AgentTeam`] and executed synchronously via [`TeamExecutor::execute`].
//!
//! Mapping decisions (recon-driven):
//! - The team spec type is [`AgentTeam`] (there is no `TeamSpec` in this
//!   tree). One [`SubAgent`] carries the rendered prompt.
//! - Toolbelt: non-empty `spec.toolbelt` maps onto the per-agent
//!   `allowed_tools` metadata key, which `TeamExecutor::build_agent_policy`
//!   enforces against the sub-agent tool snapshot. Names must match registry
//!   tool names (`mailbox`, `CatalogTool`, `WebSearchTool`, …); an empty
//!   toolbelt leaves the agent unrestricted (minus the structural
//!   sub-agent exclusions: team/agent-spawn and anti-tamper tools).
//! - Budget: `BudgetCap.max_tokens` and `BudgetCap.max_cost_usd` map onto
//!   the per-agent `max_tokens` / `max_cost_usd` metadata keys, which
//!   `build_agent_policy` turns into the query-loop's enforced
//!   `budget_exceeded` caps (`query_loop` checks both mid-run). They are
//!   ALSO carried on `TeamBudget` for the record (the executor consults
//!   `TeamBudget` only for `max_time_secs`, which is left `None` — no cap
//!   exists on `BudgetCap`; do not invent one). `BudgetCap.max_hops` is
//!   chain governance and stays loop-side (see `fixture::engine::HopTracker`).
//!   A post-hoc cost-cap warn is kept as belt-and-braces reporting.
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
//! The startup `context_fn` supplies the live mailbox inbox digest at each
//! fire (turn-boundary injection, see `fixture::context`); `TeamDispatcher`
//! holds the daemon executor `Arc` for the process lifetime.
//!
//! Router slot (24D deliverable 5, issue #162): right after `block_on_execute`
//! returns the [`TeamResult`] — before the 200-char summary clamp — the
//! dispatcher hands the run to `fixture::router::route_after_execute`, which
//! maps the spec's free-form `output_contract.message_type` onto the closed,
//! tier-gated `MailboxMessageType` enum and best-effort delivers via the
//! late-bound mesh mailbox (see `fixture::router` for the table). No mesh
//! handle set bound ⇒ journal-only, exactly as before this slot existed; the
//! mapping itself is pure-tested in `fixture::router`.

use std::sync::Arc;

use super::fixture::route_after_execute;
use super::fixture::{FixtureDispatcher, FixtureRunOutcome, FixtureSpec};
use super::team::executor::{TeamExecutor, TeamResult};
use super::team::types::{AgentTeam, SubAgent, TeamBudget};
use crate::engine::kit::MeshHandleSet;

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
    /// Late-bound mesh handles for the mailbox router slot (24D deliverable
    /// 5). Reads happen at dispatch time, so handles bound after construction
    /// are visible (same rule as `MailboxTool`).
    mesh: MeshHandleSet,
}

impl TeamDispatcher {
    /// Wrap an existing team executor.
    pub fn new(executor: Arc<TeamExecutor>) -> Self {
        Self {
            executor,
            mesh: MeshHandleSet::default(),
        }
    }

    /// Late-bind the mesh handle set so run output with an
    /// `output_contract.mailbox_to` routes into the agent mailbox.
    pub fn with_mesh(mut self, mesh: MeshHandleSet) -> Self {
        self.mesh = mesh;
        self
    }
}

/// Build the one-agent [`AgentTeam`] for one fixture run. Pure so the field
/// mapping is unit-testable without an executor.
///
/// Enforcement channels (all consumed by `TeamExecutor::build_agent_policy`
/// and the query loop): `allowed_tools`, `max_tokens`, `max_cost_usd`.
pub fn build_team_spec(spec: &FixtureSpec, prompt: &str, run_id: &str) -> AgentTeam {
    let mut agent = SubAgent::new(run_id, prompt);
    agent.name = format!("fixture:{}", spec.id);
    agent
        .metadata
        .insert("fixture_id".to_string(), spec.id.clone());
    agent
        .metadata
        .insert("fixture_run_id".to_string(), run_id.to_string());
    // Toolbelt → enforced per-agent allowlist (registry tool names; empty =
    // unrestricted minus structural sub-agent exclusions).
    if !spec.toolbelt.is_empty() {
        agent
            .metadata
            .insert("allowed_tools".to_string(), spec.toolbelt.join(","));
    }
    // Budget caps → enforced per-agent policy caps (query-loop
    // budget_exceeded path), not just bookkeeping.
    if let Some(tokens) = spec.budget.max_tokens {
        agent
            .metadata
            .insert("max_tokens".to_string(), tokens.to_string());
    }
    if let Some(cost) = spec.budget.max_cost_usd {
        agent
            .metadata
            .insert("max_cost_usd".to_string(), cost.to_string());
    }

    // The wrapper team is a dispatch vehicle, not orchestration: it holds the
    // single fixture agent, so its rollup would repeat that agent's spend a
    // third time (the agent line and `fixture.run.end` already carry it).
    // Opt out of the 24C rollup — the agent's own `task.completed` line stays.
    let mut team = AgentTeam::new(
        format!("fixture-{}", spec.id),
        format!("fixture '{}' run {run_id}", spec.id),
    )
    .without_rollup();
    team.add_agent(agent).expect("unique agent id");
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
/// on top of the per-agent policy enforcement (the policy stops the run; this
/// surfaces the breach in the feed line).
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
            crate::log_lifecycle!(
                warn,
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
        chain: &str,
    ) -> FixtureRunOutcome {
        crate::log_lifecycle!(
            info,
            run_id = %run_id,
            "[fixture-dispatch] firing {} (run {})",
            spec.id,
            run_id
        );
        let team = build_team_spec(spec, &rendered_prompt, run_id);
        match block_on_execute(&self.executor, team) {
            Ok(result) => {
                // Router slot (issue #162): map the spec's free-form
                // message_type onto the tier-gated mailbox kinds and deliver
                // best-effort, BEFORE the summary clamp so the envelope
                // carries the full agent output. The fire's governance chain
                // rides along so the drain-site notify can re-enter it.
                // Never fails the run.
                route_after_execute(&self.mesh, spec, &result, run_id, chain);
                let outcome = outcome_from_team_result(&result, spec.budget.max_cost_usd);
                crate::log_lifecycle!(
                    info,
                    run_id = %run_id,
                    "[fixture-dispatch] done {} (run {}): ok={} tokens={} cost=${:.4} dur={}ms summary={}",
                    spec.id,
                    run_id,
                    outcome.ok,
                    outcome.tokens_used,
                    outcome.cost_usd,
                    outcome.duration_ms,
                    outcome.summary
                );
                outcome
            }
            Err(err) => {
                crate::log_lifecycle!(
                    error,
                    run_id = %run_id,
                    "[fixture-dispatch] error {} (run {}): {err}",
                    spec.id,
                    run_id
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
        // The wrapper team is not orchestration: its rollup would repeat the
        // run's spend a third time (agent line + fixture.run.end already do).
        assert!(!team.emit_rollup);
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
    fn build_team_spec_enforces_toolbelt_and_budget_via_metadata() {
        // Regression (24D review C3/I1): caps and the toolbelt must ride the
        // per-agent metadata keys that `TeamExecutor::build_agent_policy`
        // enforces, not just the decorative TeamBudget record.
        let spec = spec_with_budget(BudgetCap {
            max_tokens: Some(1234),
            max_cost_usd: Some(0.25),
            ..BudgetCap::default()
        });
        let mut spec = spec;
        spec.toolbelt = vec!["mailbox".to_string(), "CatalogTool".to_string()];
        let agent = &build_team_spec(&spec, "p", "r1").agents[0];
        assert_eq!(
            agent.metadata.get("allowed_tools").map(String::as_str),
            Some("mailbox,CatalogTool")
        );
        assert_eq!(
            agent.metadata.get("max_tokens").map(String::as_str),
            Some("1234")
        );
        assert_eq!(
            agent.metadata.get("max_cost_usd").map(String::as_str),
            Some("0.25")
        );
    }

    #[test]
    fn build_team_spec_omits_metadata_when_unset() {
        // Empty toolbelt = unrestricted (no allowed_tools key); no caps = no
        // budget metadata keys (team-policy defaults still apply).
        let mut spec = spec_with_budget(BudgetCap::default());
        spec.toolbelt.clear();
        let agent = &build_team_spec(&spec, "p", "r1").agents[0];
        assert!(!agent.metadata.contains_key("allowed_tools"));
        assert!(!agent.metadata.contains_key("max_tokens"));
        assert!(!agent.metadata.contains_key("max_cost_usd"));
        // With a toolbelt present the enforced allowlist rides along.
        let spec = spec_with_budget(BudgetCap::default());
        let agent = &build_team_spec(&spec, "p", "r1").agents[0];
        assert_eq!(
            agent.metadata.get("allowed_tools").map(String::as_str),
            Some("read,grep")
        );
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
        team.add_agent(agent).expect("unique agent id");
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
        team.add_agent(agent).expect("unique agent id");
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
        team.add_agent(agent).expect("unique agent id");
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

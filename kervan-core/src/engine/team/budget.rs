//! Budget enforcement, spend tracking, and telemetry rollup for agent teams.
//!
//! Enforces cost and token budgets across concurrent sub-agents using atomic
//! counters (`TeamBudgetGuard`), aggregates per-agent usage into unified
//! telemetry events (`task.completed`), and manages budget-exhaustion errors.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::engine::query_engine::EngineError;
use crate::engine::team::executor::TeamError;
use crate::engine::team::policy::AgentResult;
use crate::engine::team::types::{AgentTeam, SubAgent, SubAgentStatus, TeamBudget};
use crate::mesh::events_feed::{EventKind, FeedEvent};

/// Error code emitted when a team exceeds its configured cost or token budget.
pub const BUDGET_EXCEEDED_CODE: &str = "budget_exceeded";

/// Record `budget_exhausted: true` in the agent's metadata when it died at
/// its resource budget. The metadata flows into the team result and the
/// TeamTool output so orchestrators can re-dispatch with a narrower scope.
pub fn mark_budget_exhausted(agent: &mut SubAgent, error: &TeamError) {
    if error.code == BUDGET_EXCEEDED_CODE {
        agent
            .metadata
            .insert("budget_exhausted".to_string(), "true".to_string());
        agent.tokens_used = agent.tokens_used.max(error.tokens_used);
        agent.cost_usd = agent.cost_usd.max(error.cost_usd);
    }
}

/// Microdollars per USD (`1_000_000` units = $1.00) so sub-cent spend is never
/// rounded to zero (#749).
const MICROS_PER_USD: f64 = 1_000_000.0;

fn usd_to_micros(usd: f64) -> u64 {
    (usd * MICROS_PER_USD).round().max(0.0) as u64
}

/// RAII release of an in-flight cost reservation. Recorded spend consumes
/// the reservation it belongs to, so `spend + reserved` never counts the same
/// agent's upper bound twice (#1185).
pub struct CostReservation {
    shared: Arc<AtomicU64>,
    remaining: Arc<AtomicU64>,
}

impl CostReservation {
    /// Fold this agent's recorded cost against its own reservation, leaving
    /// other agents' reservations untouched (#1185).
    pub fn consume_usd(&self, cost_usd: f64) {
        let micros = usd_to_micros(cost_usd);
        if let Ok(before) =
            self.remaining
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                    Some(left.saturating_sub(micros))
                })
        {
            self.shared
                .fetch_sub(before - before.saturating_sub(micros), Ordering::Relaxed);
        }
    }
}

impl Drop for CostReservation {
    fn drop(&mut self) {
        let left = self.remaining.swap(0, Ordering::Relaxed);
        self.shared.fetch_sub(left, Ordering::Relaxed);
    }
}

/// Live team-spend ledger for one team run, shared by every agent of the run
/// through `Arc` counters (issue #162 item 6). Microdollars keep the cost
/// accumulator integral across threads without rounding sub-$0.005 spend to
/// zero (#749). Each agent folds its spend in exactly once — at the
/// authoritative `EngineEvent::Result`, or as the partial recorded by its
/// abort/timeout/budget-trip path — so the ledger is never double-counted.
/// Checked before every spawn and at each turn boundary of every agent pump.
#[derive(Clone)]
pub struct TeamBudgetGuard {
    pub(crate) max_cost_micros: Option<u64>,
    pub(crate) max_tokens: Option<u64>,
    pub(crate) spend_micros: Arc<AtomicU64>,
    pub(crate) spend_tokens: Arc<AtomicU64>,
    /// Cost reserved by in-flight agents, not yet recorded as actual spend.
    reserved_micros: Arc<AtomicU64>,
    /// #1093 run generation carried to each agent's abort registration so a
    /// fixed-id re-run cannot cross-abort an older run's engines (#1185).
    pub(crate) abort_generation: u64,
}

impl TeamBudgetGuard {
    /// Create a new budget guard with atomic counters initialized to zero.
    pub fn new(budget: &TeamBudget) -> Self {
        Self {
            max_cost_micros: budget.max_cost_usd.map(usd_to_micros),
            max_tokens: budget.max_tokens,
            spend_micros: Arc::new(AtomicU64::new(0)),
            spend_tokens: Arc::new(AtomicU64::new(0)),
            reserved_micros: Arc::new(AtomicU64::new(0)),
            abort_generation: 0,
        }
    }

    /// Stamp the run's abort generation onto the per-run ledger (#1185).
    pub fn with_abort_generation(mut self, generation: u64) -> Self {
        self.abort_generation = generation;
        self
    }

    /// Fold one agent's spend into the shared ledger.
    pub fn record(&self, tokens: u64, cost_usd: f64) {
        self.spend_tokens.fetch_add(tokens, Ordering::Relaxed);
        self.spend_micros
            .fetch_add(usd_to_micros(cost_usd), Ordering::Relaxed);
    }

    /// Record spend while consuming it against that agent's own reservation,
    /// so the pre-spawn gate never counts one agent's cost twice (#1185).
    pub fn record_with_reservation(
        &self,
        reservation: Option<&CostReservation>,
        tokens: u64,
        cost_usd: f64,
    ) {
        self.record(tokens, cost_usd);
        if let Some(res) = reservation {
            res.consume_usd(cost_usd);
        }
    }

    /// Reserve an agent's upper-bound cost while it is in flight. The
    /// reservation is released by the returned guard and never counted as
    /// actual spend (#1185).
    pub fn reserve_cost(&self, cost_usd: f64) -> CostReservation {
        let micros = usd_to_micros(cost_usd);
        self.reserved_micros.fetch_add(micros, Ordering::Relaxed);
        CostReservation {
            shared: Arc::clone(&self.reserved_micros),
            remaining: Arc::new(AtomicU64::new(micros)),
        }
    }

    /// Breach reason including the cost reserved by all in-flight agents.
    pub fn breach_reason_reserved(
        &self,
        pending_tokens: u64,
        pending_cost_usd: f64,
    ) -> Option<String> {
        let reason = self.breach_reason_live(pending_tokens, pending_cost_usd);
        if reason.is_some() {
            return reason;
        }
        let reserved = self.reserved_micros.load(Ordering::Relaxed);
        let micros = self
            .spend_micros
            .load(Ordering::Relaxed)
            .saturating_add(reserved)
            .saturating_add(usd_to_micros(pending_cost_usd));
        if let Some(max) = self.max_cost_micros {
            if micros >= max {
                return Some(format!(
                    "team cost budget reached with in-flight reservations: ${:.4} >= ${:.4}",
                    micros as f64 / MICROS_PER_USD,
                    max as f64 / MICROS_PER_USD
                ));
            }
        }
        None
    }

    /// Breach reason when the shared spend (+ `pending_tokens` not yet folded
    /// in by the calling agent) has met or exceeded a cap. Cost checks see
    /// only recorded spend.
    pub fn breach_reason(&self, pending_tokens: u64) -> Option<String> {
        self.breach_reason_live(pending_tokens, 0.0)
    }

    /// Live mid-run breach check (#450 finding 1): the recorded ledger plus
    /// the calling agent's not-yet-recorded per-turn spend (tokens AND cost).
    pub fn breach_reason_live(&self, pending_tokens: u64, pending_cost_usd: f64) -> Option<String> {
        let tokens = self
            .spend_tokens
            .load(Ordering::Relaxed)
            .saturating_add(pending_tokens);
        if let Some(max) = self.max_tokens {
            if tokens >= max {
                return Some(format!(
                    "team token budget reached: {tokens} >= {max} tokens"
                ));
            }
        }
        let pending_micros = usd_to_micros(pending_cost_usd);
        let micros = self
            .spend_micros
            .load(Ordering::Relaxed)
            .saturating_add(pending_micros);
        if let Some(max_micros) = self.max_cost_micros {
            if micros >= max_micros {
                return Some(format!(
                    "team cost budget reached: ${:.4} >= ${:.4}",
                    micros as f64 / MICROS_PER_USD,
                    max_micros as f64 / MICROS_PER_USD
                ));
            }
        }
        None
    }
}

/// Fold a completed agent run's authoritative spend into the team ledger.
/// Local pumps record at their `EngineEvent::Result`; this covers remote
/// runs (no local pump) and error-terminal runs at their join site.
pub fn record_agent_spend(guard: &TeamBudgetGuard, result: &Result<AgentResult, TeamError>) {
    match result {
        Ok(r) => guard.record(
            r.usage
                .as_ref()
                .map(crate::engine::team::policy::AgentUsage::total)
                .unwrap_or(0),
            r.cost_usd,
        ),
        Err(e) => guard.record(e.tokens_used, e.cost_usd),
    }
}

/// Assemble the `TeamError` for a stashed `EngineEvent::Error`. The terminal
/// `Result` that follows the Error carries the authoritative cumulative
/// spend, so its totals win when they arrived; per-turn sums are the
/// fallback for error paths where no `Result` follows (cost then stays 0).
pub fn finalize_team_error(
    err: EngineError,
    agent_id: &str,
    turn_tokens: u64,
    result_tokens: u64,
    result_cost: f64,
) -> TeamError {
    TeamError::with_agent(err.code, agent_id, err.message)
        .with_spend(turn_tokens.max(result_tokens), result_cost)
}

/// One per-agent usage row for the 24C team rollup. Extracted from
/// `SubAgent` at the emit site so the pure aggregation below stays
/// testable without async team state.
pub struct AgentUsageRow {
    pub agent_id: String,
    pub status: &'static str,
    pub tokens_total: u64,
    pub cost_usd: f64,
}

/// Pure payload for the per-agent `task.completed` usage extras (24C adds
/// `model`, #161 adds `tool_calls`): single source of truth for the field
/// names the telemetry panel reads (and that `dispatch.remote` mirrors).
pub fn usage_extras_json(
    tokens_in: u64,
    tokens_out: u64,
    cost_usd: f64,
    duration_ms: u64,
    turns: u32,
    model: &str,
    tool_calls: u32,
) -> Vec<(&'static str, serde_json::Value)> {
    vec![
        ("tokens_in", serde_json::json!(tokens_in)),
        ("tokens_out", serde_json::json!(tokens_out)),
        ("cost_usd", serde_json::json!(cost_usd)),
        ("duration_ms", serde_json::json!(duration_ms)),
        ("turns", serde_json::json!(turns)),
        ("model", serde_json::json!(model)),
        ("tool_calls", serde_json::json!(tool_calls)),
    ]
}

/// Pure team-rollup computation (24C): sums the per-agent rows into the one
/// `task.completed` line emitted under `agent="team-rollup"`. The token
/// in/out split is not aggregated at team level (`SubAgent` carries only
/// the combined `tokens_used`), so the rollup reports `tokens_total` plus a
/// per-agent one-liner array. `duration_ms` is omitted entirely when the
/// wall-clock stamps are missing or unparseable — a fabricated 0 would read
/// as "instant team".
pub fn rollup_fields(
    rows: &[AgentUsageRow],
    team_id: &str,
    success: bool,
    duration_ms: Option<u64>,
) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("rollup".into(), serde_json::json!(true));
    obj.insert("team_id".into(), serde_json::json!(team_id));
    obj.insert("success".into(), serde_json::json!(success));
    obj.insert("agents".into(), serde_json::json!(rows.len()));
    obj.insert(
        "tokens_total".into(),
        serde_json::json!(rows.iter().map(|r| r.tokens_total).sum::<u64>()),
    );
    obj.insert(
        "cost_usd".into(),
        serde_json::json!(rows.iter().map(|r| r.cost_usd).sum::<f64>()),
    );
    if let Some(ms) = duration_ms {
        obj.insert("duration_ms".into(), serde_json::json!(ms));
    }
    obj.insert(
        "agents_detail".into(),
        serde_json::json!(rows
            .iter()
            .map(|r| {
                serde_json::json!({
                    "agent": r.agent_id,
                    "status": r.status,
                    "tokens": r.tokens_total,
                    "cost_usd": r.cost_usd,
                })
            })
            .collect::<Vec<_>>()),
    );
    serde_json::Value::Object(obj)
}

/// Budget-less teams inherit the configured default cost cap
/// (`teams.max_total_budget_usd`) — before live enforcement, the cost/token
/// caps were decorative for teams that reached the executor without a budget
/// (issue #162 item 6). The injected budget carries no wall-clock cap, so
/// teams without one keep their unbounded wall-clock behavior; an explicit
/// team budget (including a deliberate tokens-only one) is never overridden.
/// Pure so the injection contract is unit-testable without running a team.
pub fn resolve_team_budget(team: &mut AgentTeam, default_cost_usd: f64) {
    if team.budget.is_none() {
        team.budget = Some(TeamBudget {
            max_cost_usd: Some(default_cost_usd),
            max_tokens: None,
            max_time_secs: None,
        });
    }
}

/// Assemble the `TeamError` for a team-budget trip inside an agent pump
/// (mid-run TurnEnd check). Pure so the observable contract — the shared
/// `budget_exceeded` code plus the partial spend — stays pinned.
pub fn team_budget_trip_error(
    agent_id: &str,
    reason: String,
    turn_tokens: u64,
    cost_usd: f64,
) -> TeamError {
    TeamError::with_agent(BUDGET_EXCEEDED_CODE, agent_id, reason).with_spend(turn_tokens, cost_usd)
}

/// Wall-clock milliseconds between the team's RFC3339 `started_at` and
/// `completed_at` stamps; `None` when either stamp is missing or unparseable.
pub fn wall_duration_ms(started_at: &Option<String>, completed_at: &Option<String>) -> Option<u64> {
    let start = chrono::DateTime::parse_from_rfc3339(started_at.as_ref()?).ok()?;
    let end = chrono::DateTime::parse_from_rfc3339(completed_at.as_ref()?).ok()?;
    Some((end - start).num_milliseconds().max(0) as u64)
}

/// Pure 24C team-rollup event builder: ONE `task.completed` line per team
/// execution under `agent="team-rollup"`, for teams that did not opt out. No
/// emit, no knob — `rollup_event_for` decides, so tests stay hermetic.
pub fn team_rollup_event(team: &AgentTeam, success: bool) -> FeedEvent {
    let rows: Vec<AgentUsageRow> = team
        .agents
        .iter()
        .map(|a| AgentUsageRow {
            agent_id: a.id.clone(),
            status: match a.status {
                SubAgentStatus::Pending => "pending",
                SubAgentStatus::Running => "running",
                SubAgentStatus::Completed => "completed",
                SubAgentStatus::Failed => "failed",
                SubAgentStatus::Skipped => "skipped",
            },
            tokens_total: a.tokens_used,
            cost_usd: a.cost_usd,
        })
        .collect();
    let duration_ms = wall_duration_ms(&team.started_at, &team.completed_at);
    let mut event = FeedEvent::new(EventKind::TaskCompleted)
        .agent("team-rollup")
        .reason(format!("team {} rollup", team.id));
    let fields = rollup_fields(&rows, &team.id, success, duration_ms);
    if let Some(obj) = fields.as_object() {
        for (key, value) in obj {
            event = event.extra(key, value.clone());
        }
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::team::policy::AgentUsage;

    fn zero_cost_budget() -> TeamBudget {
        TeamBudget {
            max_cost_usd: Some(0.0),
            max_tokens: None,
            max_time_secs: None,
        }
    }

    #[test]
    fn guard_records_spend_and_breaches_at_meet_or_exceed() {
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: Some(0.30),
            max_tokens: Some(1_000),
            max_time_secs: None,
        });
        assert_eq!(guard.breach_reason(0), None, "fresh ledger is under cap");

        guard.record(400, 0.10);
        guard.record(600, 0.20);
        assert_eq!(guard.spend_tokens.load(Ordering::Relaxed), 1_000);
        assert_eq!(guard.spend_micros.load(Ordering::Relaxed), 300_000);

        // Caps bind at meet-or-exceed, matching the deleted snapshot check.
        let reason = guard.breach_reason(0).expect("token cap met");
        assert!(reason.contains("token budget"), "got: {reason}");
    }

    #[test]
    fn guard_pending_tokens_trip_mid_run() {
        // The TurnEnd check passes the calling agent's not-yet-recorded
        // per-turn sums, so a single-agent team trips before its Result.
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: None,
            max_tokens: Some(500),
            max_time_secs: None,
        });
        assert_eq!(guard.breach_reason(400), None);
        let reason = guard.breach_reason(600).expect("pending pushes over");
        assert!(reason.contains("500"), "reason names the cap: {reason}");
    }

    #[test]
    fn guard_zero_cap_trips_immediately() {
        let guard = TeamBudgetGuard::new(&zero_cost_budget());
        let reason = guard.breach_reason(0).expect("zero cap binds at once");
        assert!(reason.contains("cost budget"), "got: {reason}");
    }

    #[test]
    fn guard_without_caps_never_breaches() {
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: None,
            max_tokens: None,
            max_time_secs: Some(60),
        });
        guard.record(1_000_000, 99.0);
        assert_eq!(guard.breach_reason(1_000_000), None);
    }

    #[test]
    fn budget_trip_error_carries_code_spend_and_marks_agent() {
        // The observable contract of the mid-run TurnEnd trip: the shared
        // budget_exceeded code (orchestrators re-dispatch on it) plus the
        // partial spend, which mark_budget_exhausted then surfaces.
        let err = team_budget_trip_error("worker", "team cost budget reached".into(), 12_345, 0.0);
        assert_eq!(err.code, BUDGET_EXCEEDED_CODE);
        assert_eq!(err.agent_id.as_deref(), Some("worker"));
        assert_eq!(err.tokens_used, 12_345);

        let mut agent = SubAgent::new("worker", "Task");
        mark_budget_exhausted(&mut agent, &err);
        assert_eq!(
            agent.metadata.get("budget_exhausted").map(String::as_str),
            Some("true")
        );
        assert_eq!(agent.tokens_used, 12_345);
    }

    #[test]
    fn resolve_team_budget_injects_cost_only_default() {
        let mut team = AgentTeam::new("t", "task");
        resolve_team_budget(&mut team, 10.0);
        let budget = team.budget.expect("default injected");
        assert_eq!(budget.max_cost_usd, Some(10.0));
        assert_eq!(budget.max_tokens, None);
        // No wall-clock surprise: budget-less teams keep their unbounded
        // wall-clock behavior.
        assert_eq!(budget.max_time_secs, None);
    }

    #[test]
    fn resolve_team_budget_never_overrides_explicit_budget() {
        let mut team = AgentTeam::new("t", "task").with_budget(TeamBudget {
            max_cost_usd: None,
            max_tokens: Some(1_000),
            max_time_secs: Some(30),
        });
        resolve_team_budget(&mut team, 10.0);
        let budget = team.budget.expect("kept");
        assert_eq!(budget.max_cost_usd, None, "tokens-only budget untouched");
        assert_eq!(budget.max_tokens, Some(1_000));
        assert_eq!(budget.max_time_secs, Some(30));
    }

    #[test]
    fn record_agent_spend_folds_remote_results_and_error_partials() {
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: Some(0.5),
            max_tokens: None,
            max_time_secs: None,
        });

        let ok = Ok(AgentResult::success("remote-1", "done".to_string())
            .with_usage(AgentUsage::new(300, 200))
            .with_cost(0.25));
        record_agent_spend(&guard, &ok);
        assert_eq!(guard.spend_tokens.load(Ordering::Relaxed), 500);
        assert_eq!(guard.spend_micros.load(Ordering::Relaxed), 250_000);

        let err = Err(TeamError::with_agent("aborted", "remote-2", "boom").with_spend(700, 0.5));
        record_agent_spend(&guard, &err);
        assert_eq!(guard.spend_tokens.load(Ordering::Relaxed), 1_200);
        assert_eq!(guard.spend_micros.load(Ordering::Relaxed), 750_000);
        assert!(guard.breach_reason(0).is_some(), "cap now breached");
    }

    #[test]
    fn test_mark_budget_exhausted_flags_only_budget_deaths() {
        let mut agent = SubAgent::new("worker", "Task");

        let budget_death = TeamError::with_agent(
            BUDGET_EXCEEDED_CODE,
            "worker",
            "Query reached: stopped after 6 turn(s), 50000 tokens",
        )
        .with_spend(80_000, 0.26);
        mark_budget_exhausted(&mut agent, &budget_death);
        assert_eq!(
            agent.metadata.get("budget_exhausted").map(String::as_str),
            Some("true")
        );
        assert_eq!(agent.tokens_used, 80_000);

        // Generic failures must not carry the marker.
        let mut agent = SubAgent::new("worker", "Task");
        let other = TeamError::with_agent("api_error", "worker", "boom");
        mark_budget_exhausted(&mut agent, &other);
        assert!(!agent.metadata.contains_key("budget_exhausted"));
    }

    #[test]
    fn test_finalize_team_error_prefers_authoritative_result_spend() {
        // Budget death: the terminal Result followed the Error, so its
        // cumulative cost/tokens win over the per-turn sums.
        let err = EngineError {
            code: BUDGET_EXCEEDED_CODE.to_string(),
            message: "Query cost budget reached: stopped after 6 turn(s)".to_string(),
            details: None,
        };
        let team_error = finalize_team_error(err, "worker", 40_000, 82_000, 0.31);
        assert_eq!(team_error.code, "budget_exceeded");
        assert_eq!(team_error.agent_id.as_deref(), Some("worker"));
        assert_eq!(team_error.tokens_used, 82_000);
        assert!((team_error.cost_usd - 0.31).abs() < 1e-9);

        // Fatal death with no following Result: per-turn sums are the
        // fallback and cost stays at its recorded (zero) value.
        let err = EngineError {
            code: "api_error".to_string(),
            message: "boom".to_string(),
            details: None,
        };
        let team_error = finalize_team_error(err, "worker", 12_345, 0, 0.0);
        assert_eq!(team_error.tokens_used, 12_345);
        assert_eq!(team_error.cost_usd, 0.0);
    }

    #[test]
    fn usage_extras_payload_includes_model_and_usage_keys() {
        let extras = usage_extras_json(10, 20, 0.5, 1_500, 3, "claude-sonnet-4-20250514", 7);
        let keys: Vec<&str> = extras.iter().map(|(k, _)| *k).collect();
        for key in [
            "tokens_in",
            "tokens_out",
            "cost_usd",
            "duration_ms",
            "turns",
            "model",
            "tool_calls",
        ] {
            assert!(keys.contains(&key), "missing usage key: {key}");
        }
        let model = extras
            .iter()
            .find(|(k, _)| *k == "model")
            .expect("model key");
        assert_eq!(model.1, serde_json::json!("claude-sonnet-4-20250514"));
        let tool_calls = extras
            .iter()
            .find(|(k, _)| *k == "tool_calls")
            .expect("tool_calls key");
        assert_eq!(tool_calls.1, serde_json::json!(7));
    }

    #[test]
    fn rollup_fields_sums_agent_rows() {
        let rows = vec![
            AgentUsageRow {
                agent_id: "alpha".to_string(),
                status: "completed",
                tokens_total: 100,
                cost_usd: 0.50,
            },
            AgentUsageRow {
                agent_id: "beta".to_string(),
                status: "failed",
                tokens_total: 50,
                cost_usd: 0.25,
            },
        ];
        let rollup = rollup_fields(&rows, "team-1", false, Some(4_000));
        assert_eq!(rollup["rollup"], true);
        assert_eq!(rollup["team_id"], "team-1");
        assert_eq!(rollup["success"], false);
        assert_eq!(rollup["agents"], 2);
        assert_eq!(rollup["tokens_total"], 150);
        assert!((rollup["cost_usd"].as_f64().unwrap() - 0.75).abs() < 1e-9);
        assert_eq!(rollup["duration_ms"], 4_000);
        let detail = rollup["agents_detail"].as_array().expect("agents_detail");
        assert_eq!(detail.len(), 2);
        assert_eq!(detail[0]["agent"], "alpha");
        assert_eq!(detail[0]["tokens"], 100);
        assert_eq!(detail[1]["status"], "failed");
        assert_eq!(detail[1]["cost_usd"], serde_json::json!(0.25));
    }

    #[test]
    fn rollup_fields_omits_duration_when_stamps_missing() {
        let rollup = rollup_fields(&[], "team-1", true, None);
        assert!(rollup.get("duration_ms").is_none());
        assert_eq!(rollup["tokens_total"], 0);
        let detail = rollup["agents_detail"].as_array().expect("agents_detail");
        assert!(detail.is_empty());
    }

    #[test]
    fn team_rollup_event_carries_totals_and_detail() {
        let mut team = AgentTeam::new("team-1", "ship the thing");
        let mut done = SubAgent::new("alpha", "do alpha");
        done.complete("ok".to_string(), 100, 0.5);
        let mut broken = SubAgent::new("beta", "do beta");
        broken.fail("boom".to_string());
        broken.tokens_used = 50;
        broken.cost_usd = 0.25;
        team.agents = vec![done, broken];
        team.started_at = Some("2026-10-15T00:00:00Z".to_string());
        team.completed_at = Some("2026-10-15T00:00:02Z".to_string());

        let event = team_rollup_event(&team, false);
        assert_eq!(event.agent.as_deref(), Some("team-rollup"));
        let extras: serde_json::Value = event
            .extra
            .iter()
            .cloned()
            .collect::<serde_json::Map<String, serde_json::Value>>()
            .into();
        assert_eq!(extras["rollup"], true);
        assert_eq!(extras["success"], false);
        assert_eq!(extras["agents"], 2);
        assert_eq!(extras["tokens_total"], 150);
        assert!((extras["cost_usd"].as_f64().unwrap() - 0.75).abs() < 1e-9);
        assert_eq!(extras["duration_ms"], 2_000);
        let detail = extras["agents_detail"].as_array().expect("agents_detail");
        assert_eq!(detail[1]["status"], "failed");
        assert_eq!(detail[1]["tokens"], 50);
    }

    #[test]
    fn wall_duration_ms_parses_delta_and_none_on_missing_start() {
        let start = Some("2026-10-15T00:00:00Z".to_string());
        let end = Some("2026-10-15T00:00:02Z".to_string());
        assert_eq!(wall_duration_ms(&start, &end), Some(2000));
        assert_eq!(wall_duration_ms(&None, &end), None);
        assert_eq!(wall_duration_ms(&start, &None), None);
    }

    /// #450 finding 1: the LIVE breach check counts the calling agent's
    /// not-yet-recorded cost, so a cost-only cap trips mid-run.
    #[test]
    fn live_breach_counts_pending_cost() {
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: Some(1.00),
            max_tokens: None,
            max_time_secs: None,
        });
        // No recorded spend, no pending cost: fine.
        assert!(guard.breach_reason_live(0, 0.0).is_none());
        // Recorded spend 0.60 + in-flight 0.50 = 1.10 >= 1.00: trips.
        guard.record(0, 0.60);
        let reason = guard
            .breach_reason_live(0, 0.50)
            .expect("pending cost must trip the cap mid-run");
        assert!(reason.contains("cost budget reached"));
        // Below the cap with the same pending delta: no trip.
        let guard2 = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: Some(1.00),
            max_tokens: None,
            max_time_secs: None,
        });
        guard2.record(0, 0.60);
        assert!(guard2.breach_reason_live(0, 0.30).is_none());
    }

    /// The token-only path still works for callers passing only tokens.
    #[test]
    fn legacy_breach_reason_unchanged() {
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: Some(1.00),
            max_tokens: Some(100),
            max_time_secs: None,
        });
        assert!(guard.breach_reason(100).is_some());
        assert!(guard.breach_reason(50).is_none());
    }

    /// #749: sub-$0.005 spend must accumulate in microdollars instead of
    /// rounding to zero cents.
    #[test]
    fn guard_tracks_sub_cent_spend_in_microdollars() {
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: Some(0.01),
            max_tokens: None,
            max_time_secs: None,
        });
        for _ in 0..9 {
            guard.record(10, 0.001);
        }
        assert_eq!(guard.spend_micros.load(Ordering::Relaxed), 9_000);
        assert!(guard.breach_reason(0).is_none());
        guard.record(10, 0.001);
        assert_eq!(guard.spend_micros.load(Ordering::Relaxed), 10_000);
        let reason = guard
            .breach_reason(0)
            .expect("10 x $0.001 must trip $0.01 cap");
        assert!(reason.contains("cost budget reached"), "got: {reason}");
    }
}

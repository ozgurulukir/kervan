//! Budget / iteration-grace decisions for [`TurnRetryState`]: telemetry
//! level crossings, resource-budget grace, and the 70%/90%/100% iteration
//! pressure gradient. Split out of `turn_retry_state` so that file stays
//! under the length ratchet; the state fields live there.

use super::turn_retry_state::{BudgetAction, BudgetKind, TurnRetryState};
use super::{newly_crossed_budget_level, BUDGET_TELEMETRY_LEVELS};

impl TurnRetryState {
    /// Advance a budget telemetry level, returning the newly crossed percent.
    pub(super) fn cross_budget_level(&mut self, percent: u64, kind: BudgetKind) -> Option<u64> {
        let announced = match kind {
            BudgetKind::Token => &mut self.token_telemetry_announced,
            BudgetKind::Cost => &mut self.cost_telemetry_announced,
        };
        let level = newly_crossed_budget_level(percent, *announced)?;
        *announced = BUDGET_TELEMETRY_LEVELS
            .iter()
            .position(|&l| l == level)
            .unwrap_or(0)
            + 1;
        Some(level)
    }

    /// Grace injection / hard stop for the cost+token budget.
    pub(super) fn observe_resource_budget(
        &mut self,
        cost_hit: bool,
        token_hit: bool,
        turn_count: u32,
    ) -> BudgetAction {
        if !cost_hit && !token_hit {
            return BudgetAction::None;
        }
        if self
            .budget_grace_turn
            .is_some_and(|grace| turn_count > grace)
        {
            return BudgetAction::Stop {
                reason: "budget_exceeded",
            };
        }
        if self.budget_grace_turn.is_none() {
            self.budget_grace_turn = Some(turn_count);
            return BudgetAction::InjectGrace;
        }
        BudgetAction::None
    }

    /// True once either grace message (resource budget or iteration limit)
    /// has been injected: the next response is the grace response, whose
    /// tool calls must not execute (#1198).
    pub(super) fn grace_active(&self) -> bool {
        self.budget_exhausted_injected || self.budget_grace_turn.is_some()
    }

    /// 70%/90% iteration warnings, each fired at most once per query.
    pub(super) fn iteration_warnings(
        &mut self,
        attempt_count: u32,
        max_turns: u32,
    ) -> (bool, bool) {
        let ratio = attempt_count as f32 / max_turns as f32;
        let warn_70 = ratio >= 0.7 && !self.budget_warned_70;
        if warn_70 {
            self.budget_warned_70 = true;
        }
        let warn_90 = ratio >= 0.9 && !self.budget_warned_90;
        if warn_90 {
            self.budget_warned_90 = true;
        }
        (warn_70, warn_90)
    }

    /// Whether to inject the final-answer handoff at the iteration limit.
    pub(super) fn should_inject_exhaustion(&mut self, attempt_count: u32, max_turns: u32) -> bool {
        if attempt_count == max_turns && !self.budget_exhausted_injected {
            self.budget_exhausted_injected = true;
            return true;
        }
        false
    }
}

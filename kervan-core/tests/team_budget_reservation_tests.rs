//! Regression tests for #1185: the pre-spawn budget gate must see cost
//! reserved by in-flight agents, not only recorded spend.

use kervan_core::engine::team::budget::TeamBudgetGuard;
use kervan_core::engine::team::types::TeamBudget;

#[test]
fn in_flight_reservation_blocks_the_next_spawn() {
    let guard = TeamBudgetGuard::new(&TeamBudget {
        max_cost_usd: Some(1.0),
        ..Default::default()
    });
    assert!(guard.breach_reason_reserved(0, 0.0).is_none());
    let reservation = guard.reserve_cost(1.0);
    assert!(guard.breach_reason_reserved(0, 0.0).is_some());
    drop(reservation);
    assert!(guard.breach_reason_reserved(0, 0.0).is_none());
}

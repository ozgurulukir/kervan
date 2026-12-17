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

/// An in-flight agent's recorded spend must consume its own reservation, not
/// stack on top of it. Without this, $0.40 recorded against a $0.60 upper
/// bound reads as $1.00 committed and blocks the next spawn (#1185).
#[test]
fn recorded_spend_consumes_only_its_own_reservation() {
    let guard = TeamBudgetGuard::new(&TeamBudget {
        max_cost_usd: Some(1.0),
        ..Default::default()
    });
    let first = guard.reserve_cost(0.6);
    assert!(guard.breach_reason_reserved(0, 0.0).is_none());

    guard.record_with_reservation(Some(&first), 0, 0.4);
    // $0.40 spend + $0.20 remaining reservation = $0.60, not $1.00.
    assert!(
        guard.breach_reason_reserved(0, 0.0).is_none(),
        "recorded spend must not double-count its own reservation"
    );

    // A second in-flight agent's reservation is unaffected by the first's
    // recorded spend: $0.40 + $0.20 + $0.50 = $1.10 breaches.
    let second = guard.reserve_cost(0.5);
    assert!(guard.breach_reason_reserved(0, 0.0).is_some());

    drop(first);
    assert!(
        guard.breach_reason_reserved(0, 0.0).is_none(),
        "$0.40 + $0.50 = $0.90 is under the cap"
    );
    drop(second);
    assert!(guard.breach_reason_reserved(0, 0.0).is_none());
}

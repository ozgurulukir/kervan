//! Hermetic tests for [`super::BudgetManager`]: every manager that
//! persists uses an injected tempdir path, never the real
//! `~/.kervan/budget.json` (#1198).

use super::*;

fn make_model(cost_1k_in: f64, cost_1k_out: f64) -> ModelInfo {
    ModelInfo::new("test-model", "test", 100_000, cost_1k_in, cost_1k_out)
}

#[test]
fn test_new_budget_manager() {
    let bm = BudgetManager::new(10.0, 200.0);
    assert_eq!(bm.daily_limit, 10.0);
    assert_eq!(bm.monthly_limit, 200.0);
    assert_eq!(bm.current_daily, 0.0);
    assert_eq!(bm.current_monthly, 0.0);
    assert_eq!(bm.remaining_daily(), 10.0);
    assert_eq!(bm.remaining_monthly(), 200.0);
}

#[test]
fn test_can_afford_allowed() {
    let mut bm = BudgetManager::new(10.0, 200.0);
    let model = make_model(0.003, 0.015); // Sonnet-like pricing
                                          // 1000 tokens → input=700, output=300 → cost ~0.0066
    let result = bm.can_afford(&model, 1000);
    assert_eq!(result, BudgetResult::Allowed);
}

#[test]
fn test_can_afford_blocked_daily() {
    let mut bm = BudgetManager::new(0.001, 200.0); // very small daily limit
    let model = make_model(0.003, 0.015);

    // First spend should be blocked because even 100 tokens exceeds $0.001
    let result = bm.can_afford(&model, 1000);
    assert!(matches!(result, BudgetResult::Blocked { .. }));
}

#[test]
fn test_can_afford_blocked_monthly() {
    let mut bm = BudgetManager::new(100.0, 0.0001); // tiny monthly limit
    let model = make_model(0.003, 0.015);
    let result = bm.can_afford(&model, 1000);
    assert!(matches!(result, BudgetResult::Blocked { .. }));
}

#[test]
fn test_can_afford_warning_near_limit() {
    let mut bm = BudgetManager::new(0.01, 200.0);

    // Spend enough to get close to the limit
    bm.current_daily = 0.0095; // 95% of $0.01

    // 1000 tokens → ~$0.0066, would push over but...
    // Actually let's test with a tiny cost
    let cheap_model = make_model(0.0001, 0.0001);
    let result = bm.can_afford(&cheap_model, 100);
    // After 95% usage, even a small cost triggers warning if it puts us over 90%
    assert!(matches!(result, BudgetResult::Warning { .. }));
}

#[test]
fn test_record_cost() {
    let tmp = tempfile::tempdir().unwrap();
    let mut bm = BudgetManager::new(10.0, 200.0).with_persist_path(tmp.path().join("budget.json"));
    bm.record_cost(0.05);
    assert!((bm.current_daily - 0.05).abs() < 0.0001);
    assert!((bm.current_monthly - 0.05).abs() < 0.0001);
    assert!((bm.remaining_daily() - 9.95).abs() < 0.0001);
}

#[test]
fn test_record_cost_accumulates() {
    let tmp = tempfile::tempdir().unwrap();
    let mut bm = BudgetManager::new(10.0, 200.0).with_persist_path(tmp.path().join("budget.json"));
    bm.record_cost(1.0);
    bm.record_cost(2.0);
    bm.record_cost(0.5);
    assert!((bm.current_daily - 3.5).abs() < 0.0001);
    assert!((bm.current_monthly - 3.5).abs() < 0.0001);
}

#[test]
fn test_remaining_daily() {
    let mut bm = BudgetManager::new(10.0, 200.0);
    bm.current_daily = 7.5;
    assert!((bm.remaining_daily() - 2.5).abs() < 0.0001);
}

#[test]
fn test_remaining_monthly() {
    let mut bm = BudgetManager::new(10.0, 200.0);
    bm.current_monthly = 150.0;
    assert!((bm.remaining_monthly() - 50.0).abs() < 0.0001);
}

#[test]
fn test_save_and_load() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");

    let mut bm = BudgetManager::new(5.0, 100.0).with_persist_path(path.clone());
    bm.record_cost(2.5);

    // Load back through the injected-path seam — never the global path.
    let loaded = BudgetManager::load_from(path.clone());
    assert!((loaded.current_daily - 2.5).abs() < 0.0001);
    assert_eq!(loaded.daily_limit, 5.0);
    assert_eq!(loaded.monthly_limit, 100.0);

    let json = serde_json::to_string(&bm).unwrap();
    let parsed: BudgetManager = serde_json::from_str(&json).unwrap();
    assert!((parsed.current_daily - 2.5).abs() < 0.0001);
    assert_eq!(parsed.daily_limit, 5.0);
    assert_eq!(parsed.monthly_limit, 100.0);
}

#[test]
fn load_from_missing_file_creates_defaults_at_path() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let loaded = BudgetManager::load_from(path.clone());
    assert_eq!(loaded.daily_limit, 10.0);
    assert_eq!(loaded.monthly_limit, 200.0);
    assert!(path.exists(), "defaults persisted at the injected path");
}

#[test]
fn month_change_resets_daily_even_when_day_number_matches() {
    // Regression (#1198): Jan 15 -> Feb 15 — same day-of-month, new month.
    // The monthly reset used to overwrite `last_monthly_reset_month`
    // before the daily check compared against it, so the daily counter
    // survived the month boundary with a stale balance.
    let mut bm = BudgetManager::new(10.0, 200.0);
    bm.current_daily = 7.5;
    bm.current_monthly = 150.0;
    bm.last_daily_reset_day = 15;
    bm.last_monthly_reset_month = 1;
    bm.last_reset_year = 2026;
    bm.ensure_reset_at(15, 2, 2026);
    assert_eq!(bm.current_daily, 0.0);
    assert_eq!(bm.current_monthly, 0.0);
    assert_eq!(bm.last_daily_reset_day, 15);
    assert_eq!(bm.last_monthly_reset_month, 2);
}

#[test]
fn same_day_keeps_counters_and_day_change_resets_daily_only() {
    let mut bm = BudgetManager::new(10.0, 200.0);
    bm.current_daily = 7.5;
    bm.current_monthly = 150.0;
    bm.last_daily_reset_day = 15;
    bm.last_monthly_reset_month = 2;
    bm.last_reset_year = 2026;
    bm.ensure_reset_at(15, 2, 2026);
    assert_eq!(bm.current_daily, 7.5);
    assert_eq!(bm.current_monthly, 150.0);
    bm.ensure_reset_at(16, 2, 2026);
    assert_eq!(bm.current_daily, 0.0);
    assert_eq!(bm.current_monthly, 150.0);
}

#[test]
fn test_default_budget_manager() {
    let bm = BudgetManager::default();
    assert_eq!(bm.daily_limit, 10.0);
    assert_eq!(bm.monthly_limit, 200.0);
}

#[test]
fn test_budget_result_debug() {
    let allowed = BudgetResult::Allowed;
    let warning = BudgetResult::Warning {
        message: "test warning".into(),
    };
    let blocked = BudgetResult::Blocked {
        reason: "test reason".into(),
    };
    assert_ne!(format!("{:?}", allowed), "");
    assert!(format!("{:?}", warning).contains("test warning"));
    assert!(format!("{:?}", blocked).contains("test reason"));
}

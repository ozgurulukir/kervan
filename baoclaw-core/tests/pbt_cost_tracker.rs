//! PBT: Property 11 — Cost calculation formula (config-driven pricing)
//! PBT: Property 12 — Cost accumulation invariant
//!
//! Pricing semantics: only models declared via `unit_price` in a profile are
//! priced; undeclared models cost 0.0 silently (no default fallback).
//!
//! **Validates: Requirements 5.1, 5.2, 5.3, 5.4, 5.5**

use proptest::prelude::*;

use baoclaw_core::config::{ModelProfile, ModelUnitPrice};
use baoclaw_core::engine::cost_tracker::{pricing_from_profiles, CostTracker};
use baoclaw_core::models::message::Usage;

/// Declared test rates (USD per MTok).
const IN_RATE: f64 = 0.15;
const OUT_RATE: f64 = 0.50;
const CW_RATE: f64 = 0.15; // cache_write omitted in profile -> defaults to input
const CR_RATE: f64 = 0.03;

const DECLARED: &str = "priced-model";
const UNDECLARED: &str = "unpriced-model";

/// Strategy for generating arbitrary Usage values.
fn usage_strategy() -> impl Strategy<Value = Usage> {
    (
        0u64..10_000_000,
        0u64..10_000_000,
        prop::option::of(0u64..10_000_000),
        prop::option::of(0u64..10_000_000),
    )
        .prop_map(|(input, output, cache_create, cache_read)| Usage {
            input_tokens: input,
            output_tokens: output,
            cache_creation_input_tokens: cache_create,
            cache_read_input_tokens: cache_read,
        })
}

fn tracker_with_declared_model() -> CostTracker {
    let profile = ModelProfile {
        model: DECLARED.to_string(),
        api_type: "openai".to_string(),
        api_key: None,
        base_url: None,
        unit_price: Some(ModelUnitPrice {
            input: IN_RATE,
            output: OUT_RATE,
            cache_read: Some(CR_RATE),
            cache_write: None, // defaults to input rate
        }),
        context_window: 128_000,
        auto_compact_threshold_ratio: 0.8,
        max_retries_per_model: 2,
    };
    CostTracker::with_pricing(pricing_from_profiles([&profile]))
}

fn expected_cost(u: &Usage) -> f64 {
    u.input_tokens as f64 / 1e6 * IN_RATE
        + u.output_tokens as f64 / 1e6 * OUT_RATE
        + u.cache_creation_input_tokens.unwrap_or(0) as f64 / 1e6 * CW_RATE
        + u.cache_read_input_tokens.unwrap_or(0) as f64 / 1e6 * CR_RATE
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Property 11: declared model cost follows the exact formula;
    /// undeclared model is silently free (0.0), never an error.
    #[test]
    fn prop11_cost_formula_and_silent_undeclared(usage in usage_strategy()) {
        let tracker = tracker_with_declared_model();
        let got_declared = tracker.calculate_cost(&usage, DECLARED);
        prop_assert!((got_declared - expected_cost(&usage)).abs() < 1e-9,
            "declared cost {} != expected {}", got_declared, expected_cost(&usage));
        let got_undeclared = tracker.calculate_cost(&usage, UNDECLARED);
        prop_assert_eq!(got_undeclared, 0.0);
        assert!(tracker.per_million_prices(UNDECLARED).is_none());
        assert_eq!(tracker.per_million_prices(DECLARED), Some((IN_RATE, OUT_RATE)));
    }

    /// Property 12: accumulation invariant — total equals the sum of the
    /// parts, for both priced and unpriced models (tokens always summed).
    #[test]
    fn prop12_accumulation_invariant(usage1 in usage_strategy(), usage2 in usage_strategy()) {
        let mut tracker = tracker_with_declared_model();
        tracker.accumulate(&usage1, DECLARED);
        tracker.accumulate(&usage2, DECLARED);
        let expected_total = expected_cost(&usage1) + expected_cost(&usage2);
        prop_assert!((tracker.total_cost() - expected_total).abs() < 1e-9);
        prop_assert_eq!(tracker.total_usage().input_tokens, usage1.input_tokens + usage2.input_tokens);
        prop_assert_eq!(tracker.total_usage().output_tokens, usage1.output_tokens + usage2.output_tokens);

        // Undeclared accumulation: zero cost, tokens still summed.
        let mut free_tracker = tracker_with_declared_model();
        free_tracker.accumulate(&usage1, UNDECLARED);
        free_tracker.accumulate(&usage2, UNDECLARED);
        prop_assert_eq!(free_tracker.total_cost(), 0.0);
        prop_assert_eq!(free_tracker.total_usage().input_tokens, usage1.input_tokens + usage2.input_tokens);
    }
}

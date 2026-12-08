use std::collections::HashMap;
use std::sync::RwLock;

use crate::config::{KervanConfig, ModelProfile};
use crate::engine::query_engine::EMPTY_USAGE;
use crate::models::message::Usage;

/// Per-model unit prices (USD per million tokens), sourced from config.
#[derive(Clone, Debug)]
pub struct ModelPricing {
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
    pub cache_write_per_mtok: f64,
    pub cache_read_per_mtok: f64,
}

/// Process-global pricing snapshot, initialized from the loaded config at
/// daemon startup and refreshed after every successful config reload.
/// Trackers without a local pricing overlay resolve prices from here.
static GLOBAL_PRICING: RwLock<Option<HashMap<String, ModelPricing>>> = RwLock::new(None);

/// (Re)initialize the process-global pricing snapshot from a pricing map.
pub fn init_global_pricing_from_map(map: HashMap<String, ModelPricing>) {
    *GLOBAL_PRICING.write().unwrap_or_else(|e| e.into_inner()) = Some(map);
}

/// (Re)initialize the process-global pricing snapshot from the loaded config.
pub fn init_global_pricing(config: &KervanConfig) {
    init_global_pricing_from_map(pricing_from_profiles(config.model_profiles.values()));
}

/// Build the pricing map from model profiles that declare `unit_price`.
/// Keyed by model name (CostTracker looks models up by model string).
pub fn pricing_from_profiles<'a, I>(profiles: I) -> HashMap<String, ModelPricing>
where
    I: IntoIterator<Item = &'a ModelProfile>,
{
    let mut pricing = HashMap::new();
    for p in profiles {
        if let Some(up) = &p.unit_price {
            pricing.insert(
                p.model.clone(),
                ModelPricing {
                    input_per_mtok: up.input,
                    output_per_mtok: up.output,
                    cache_read_per_mtok: up.cache_read.unwrap_or(0.0),
                    cache_write_per_mtok: up.cache_write.unwrap_or(up.input),
                },
            );
        }
    }
    pricing
}

fn resolve_pricing(local: &HashMap<String, ModelPricing>, model: &str) -> Option<ModelPricing> {
    if let Some(p) = local.get(model) {
        return Some(p.clone());
    }
    let global = GLOBAL_PRICING.read().unwrap_or_else(|e| e.into_inner());
    global.as_ref().and_then(|g| g.get(model)).cloned()
}

/// Cost tracker that calculates and accumulates API call costs.
///
/// Pricing is CONFIG-DRIVEN: only models whose profile declares a
/// `unit_price` are priced - via the tracker's local overlay or the
/// process-global snapshot. Undeclared models yield ZERO cost, silently
/// and without error, by design ("no price, no accounting"); budget caps
/// never trip for undeclared models.
pub struct CostTracker {
    pricing: HashMap<String, ModelPricing>,
    current_query_cost: f64,
    total_cost: f64,
    total_usage: Usage,
}

impl CostTracker {
    /// Create a tracker that resolves prices from the process-global
    /// pricing snapshot (see [`init_global_pricing`]).
    pub fn new() -> Self {
        Self {
            pricing: HashMap::new(),
            current_query_cost: 0.0,
            total_cost: 0.0,
            total_usage: EMPTY_USAGE,
        }
    }

    /// Create a tracker with an explicit local pricing overlay that takes
    /// precedence over the global snapshot.
    pub fn with_pricing(pricing: HashMap<String, ModelPricing>) -> Self {
        Self {
            pricing,
            current_query_cost: 0.0,
            total_cost: 0.0,
            total_usage: EMPTY_USAGE,
        }
    }

    /// Build a tracker whose local overlay comes from the given config.
    pub fn from_config(config: &KervanConfig) -> Self {
        Self::with_pricing(pricing_from_profiles(config.model_profiles.values()))
    }

    /// Calculate cost for a single API call based on usage and model.
    /// Undeclared models cost 0.0 - silently, by design.
    pub fn calculate_cost(&self, usage: &Usage, model: &str) -> f64 {
        let pricing = match resolve_pricing(&self.pricing, model) {
            Some(p) => p,
            None => return 0.0,
        };
        let input_cost = (usage.input_tokens as f64 / 1_000_000.0) * pricing.input_per_mtok;
        let output_cost = (usage.output_tokens as f64 / 1_000_000.0) * pricing.output_per_mtok;
        let cache_write_cost = (usage.cache_creation_input_tokens.unwrap_or(0) as f64
            / 1_000_000.0)
            * pricing.cache_write_per_mtok;
        let cache_read_cost = (usage.cache_read_input_tokens.unwrap_or(0) as f64 / 1_000_000.0)
            * pricing.cache_read_per_mtok;
        input_cost + output_cost + cache_write_cost + cache_read_cost
    }

    /// Per-million-token unit prices for a model, when declared.
    pub fn per_million_prices(&self, model: &str) -> Option<(f64, f64)> {
        resolve_pricing(&self.pricing, model).map(|p| (p.input_per_mtok, p.output_per_mtok))
    }

    /// Accumulate a single API call's usage into current query and total costs.
    pub fn accumulate(&mut self, usage: &Usage, model: &str) {
        let cost = self.calculate_cost(usage, model);
        self.current_query_cost += cost;
        self.total_cost += cost;

        // Accumulate token counts with saturating arithmetic and a per-call
        // clamp so provider-supplied values cannot overflow a long-lived
        // tracker (issue #439).
        use crate::models::message::MAX_SINGLE_CALL_TOKENS;
        self.total_usage.input_tokens = self
            .total_usage
            .input_tokens
            .saturating_add(usage.input_tokens.min(MAX_SINGLE_CALL_TOKENS));
        self.total_usage.output_tokens = self
            .total_usage
            .output_tokens
            .saturating_add(usage.output_tokens.min(MAX_SINGLE_CALL_TOKENS));
        if let Some(cache_create) = usage.cache_creation_input_tokens {
            let slot = self
                .total_usage
                .cache_creation_input_tokens
                .get_or_insert(0);
            *slot = slot.saturating_add(cache_create.min(MAX_SINGLE_CALL_TOKENS));
        }
        if let Some(cache_read) = usage.cache_read_input_tokens {
            let slot = self.total_usage.cache_read_input_tokens.get_or_insert(0);
            *slot = slot.saturating_add(cache_read.min(MAX_SINGLE_CALL_TOKENS));
        }
    }

    /// Reset current query cost (called at the start of a new query).
    /// Preserves total_cost and total_usage.
    pub fn reset_query(&mut self) {
        self.current_query_cost = 0.0;
    }

    /// Get the current query cost.
    pub fn current_query_cost(&self) -> f64 {
        self.current_query_cost
    }

    /// Get the total accumulated cost across all queries.
    pub fn total_cost(&self) -> f64 {
        self.total_cost
    }

    /// Get the total accumulated usage across all queries.
    pub fn total_usage(&self) -> &Usage {
        &self.total_usage
    }
}

impl Default for CostTracker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static GLOBAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn make_usage(
        input: u64,
        output: u64,
        cache_create: Option<u64>,
        cache_read: Option<u64>,
    ) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_creation_input_tokens: cache_create,
            cache_read_input_tokens: cache_read,
        }
    }

    fn profile(model: &str, price: Option<(f64, f64, f64)>) -> ModelProfile {
        let unit_price = price.map(
            |(input, output, cache_read)| crate::config::ModelUnitPrice {
                input,
                output,
                cache_read: Some(cache_read),
                cache_write: None,
            },
        );
        ModelProfile {
            model: model.to_string(),
            api_type: "openai".to_string(),
            api_key: None,
            base_url: None,
            unit_price,
            context_window: 128_000,
            auto_compact_threshold_ratio: 0.8,
            max_retries_per_model: 2,
        }
    }

    #[test]
    fn test_pricing_from_profiles_keys_by_model_and_skips_undeclared() {
        let declared = profile("m-a", Some((0.15, 0.50, 0.03)));
        let undeclared = profile("m-b", None);
        let map = pricing_from_profiles([&declared, &undeclared]);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("m-a"));
        // cache_write defaults to the input price when absent.
        let p = &map["m-a"];
        assert!((p.cache_write_per_mtok - 0.15).abs() < 1e-10);
        assert!((p.cache_read_per_mtok - 0.03).abs() < 1e-10);
    }

    #[test]
    fn test_calculate_cost_declared_model_full_mix() {
        let declared = profile("m-a", Some((0.15, 0.50, 0.03)));
        let tracker = CostTracker::with_pricing(pricing_from_profiles([&declared]));
        let usage = make_usage(1_000_000, 1_000_000, Some(1_000_000), Some(1_000_000));
        // 0.15 in + 0.50 out + cache_write=input 0.15 + cache_read 0.03
        let cost = tracker.calculate_cost(&usage, "m-a");
        assert!((cost - 0.83).abs() < 1e-10, "got {}", cost);
        assert_eq!(tracker.per_million_prices("m-a"), Some((0.15, 0.50)));
    }

    #[test]
    fn test_undeclared_model_costs_zero_silently() {
        let tracker = CostTracker::new();
        let usage = make_usage(1_000_000, 1_000_000, None, None);
        assert_eq!(tracker.calculate_cost(&usage, "never-declared"), 0.0);
        assert!(tracker.per_million_prices("never-declared").is_none());
    }

    #[test]
    fn test_accumulate_zero_cost_still_sums_usage() {
        let mut tracker = CostTracker::new();
        let usage = make_usage(100, 50, Some(20), Some(10));
        tracker.accumulate(&usage, "no-price-anywhere");
        assert_eq!(tracker.total_cost(), 0.0);
        assert_eq!(tracker.total_usage().input_tokens, 100);
        assert_eq!(tracker.total_usage().output_tokens, 50);
        assert_eq!(tracker.total_usage().cache_creation_input_tokens, Some(20));
    }

    #[test]
    fn test_global_snapshot_fallback_and_overlay_precedence() {
        let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Fresh global state for the test, restored at the end.
        *GLOBAL_PRICING.write().unwrap_or_else(|e| e.into_inner()) = None;

        init_global_pricing_from_map(pricing_from_profiles([&profile(
            "global-only",
            Some((1.0, 2.0, 0.1)),
        )]));

        // Empty tracker (no overlay) resolves from the global snapshot.
        let t = CostTracker::new();
        assert_eq!(t.per_million_prices("global-only"), Some((1.0, 2.0)));
        let usage = make_usage(1_000_000, 1_000_000, None, None);
        assert!((t.calculate_cost(&usage, "global-only") - 3.0).abs() < 1e-10);

        // Local overlay takes precedence over the global snapshot.
        let overlay = CostTracker::with_pricing(pricing_from_profiles([&profile(
            "global-only",
            Some((5.0, 6.0, 0.1)),
        )]));
        assert_eq!(overlay.per_million_prices("global-only"), Some((5.0, 6.0)));
        assert!((overlay.calculate_cost(&usage, "global-only") - 11.0).abs() < 1e-10);

        // Model absent everywhere stays silent zero.
        assert_eq!(t.calculate_cost(&usage, "absent-everywhere"), 0.0);

        // Restore clean global state for other tests.
        *GLOBAL_PRICING.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Regression (issue #439): saturating behaviour near `u64::MAX`.
    #[test]
    fn test_accumulate_saturates_near_u64_max() {
        let mut tracker = CostTracker::new();
        tracker.total_usage.input_tokens = u64::MAX - 10;
        tracker.total_usage.output_tokens = u64::MAX - 5;
        tracker.total_usage.cache_creation_input_tokens = Some(u64::MAX - 1);
        tracker.total_usage.cache_read_input_tokens = Some(u64::MAX - 2);
        tracker.accumulate(
            &make_usage(u64::MAX, u64::MAX, Some(u64::MAX), Some(u64::MAX)),
            "no-price",
        );
        assert_eq!(tracker.total_usage().input_tokens, u64::MAX);
        assert_eq!(tracker.total_usage().output_tokens, u64::MAX);
        assert_eq!(
            tracker.total_usage().cache_creation_input_tokens,
            Some(u64::MAX)
        );
        assert_eq!(
            tracker.total_usage().cache_read_input_tokens,
            Some(u64::MAX)
        );
    }
}

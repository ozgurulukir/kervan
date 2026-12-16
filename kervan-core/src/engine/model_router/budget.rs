//! Budget management for model routing.
//!
//! Tracks daily and monthly spending limits, warns when approaching
//! limits, and can block expensive model usage when over budget.

use super::types::ModelInfo;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Result of a budget check for using a model.
#[derive(Clone, Debug, PartialEq)]
pub enum BudgetResult {
    /// The estimated cost is within budget.
    Allowed,
    /// The estimated cost approaches the limit; a warning is issued
    /// but the request is still allowed.
    Warning {
        /// Human-readable warning message.
        message: String,
    },
    /// The estimated cost would exceed the budget; the request is blocked.
    Blocked {
        /// Human-readable reason for blocking.
        reason: String,
    },
}

/// Manages daily and monthly spending budgets.
///
/// Persists budget state to `~/.kervan/budget.json` so that limits
/// are tracked across sessions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BudgetManager {
    /// Maximum daily spending in USD.
    pub daily_limit: f64,
    /// Maximum monthly spending in USD.
    pub monthly_limit: f64,
    /// Amount spent today in USD.
    pub current_daily: f64,
    /// Amount spent this month in USD.
    pub current_monthly: f64,
    /// Day of month when the daily counter was last reset (1-31).
    last_daily_reset_day: u32,
    /// Month when the monthly counter was last reset (1-12).
    last_monthly_reset_month: u32,
    /// Year when counters were last checked.
    last_reset_year: i32,

    /// Path to the persistence file (not serialized).
    #[serde(skip)]
    persist_path: Option<PathBuf>,
}

impl BudgetManager {
    /// Create a new BudgetManager with the given limits.
    ///
    /// # Arguments
    ///
    /// * `daily_limit` - Maximum spending per day (USD).
    /// * `monthly_limit` - Maximum spending per month (USD).
    pub fn new(daily_limit: f64, monthly_limit: f64) -> Self {
        use chrono::{Datelike, Local};
        let now = Local::now();
        Self {
            daily_limit,
            monthly_limit,
            current_daily: 0.0,
            current_monthly: 0.0,
            last_daily_reset_day: now.day(),
            last_monthly_reset_month: now.month(),
            last_reset_year: now.year(),
            persist_path: None,
        }
    }

    /// Check whether using the given model with estimated tokens is within budget.
    ///
    /// # Arguments
    ///
    /// * `model` - The model being considered.
    /// * `estimated_tokens` - Estimated total tokens (input + output) for the request.
    ///
    /// # Returns
    ///
    /// A [`BudgetResult`] indicating whether the cost is allowed, warned, or blocked.
    pub fn can_afford(&mut self, model: &ModelInfo, estimated_tokens: u64) -> BudgetResult {
        self.ensure_reset();

        // Estimate cost: assume 70% input, 30% output tokens
        let input_tokens = (estimated_tokens as f64 * 0.7) as u64;
        let output_tokens = (estimated_tokens as f64 * 0.3) as u64;
        let estimated_cost = model.estimate_cost(input_tokens, output_tokens);

        // Check monthly first (harder limit)
        if self.monthly_limit > 0.0 && self.current_monthly + estimated_cost > self.monthly_limit {
            return BudgetResult::Blocked {
                reason: format!(
                    "Monthly budget exceeded: ${:.2} spent of ${:.2} limit, \
                     estimated ${:.4} for this request",
                    self.current_monthly, self.monthly_limit, estimated_cost
                ),
            };
        }

        // Check daily
        if self.daily_limit > 0.0 {
            let projected = self.current_daily + estimated_cost;

            // If already over, block
            if self.current_daily >= self.daily_limit {
                return BudgetResult::Blocked {
                    reason: format!(
                        "Daily budget exhausted: ${:.2} of ${:.2}",
                        self.current_daily, self.daily_limit
                    ),
                };
            }

            // If near limit (within 10%), warn
            if projected > self.daily_limit * 0.9 && projected <= self.daily_limit {
                return BudgetResult::Warning {
                    message: format!(
                        "Approaching daily budget limit: ${:.2} / ${:.2} (${:.4} remaining)",
                        self.current_daily,
                        self.daily_limit,
                        self.daily_limit - self.current_daily
                    ),
                };
            }

            // If over, block
            if projected > self.daily_limit {
                return BudgetResult::Blocked {
                    reason: format!(
                        "Daily budget would be exceeded: ${:.2} spent + ${:.4} estimated \
                         > ${:.2} limit",
                        self.current_daily, estimated_cost, self.daily_limit
                    ),
                };
            }
        }

        BudgetResult::Allowed
    }

    /// Record a cost after a model call has been made.
    ///
    /// This adds the cost to daily and monthly totals and persists
    /// the updated state to disk.
    pub fn record_cost(&mut self, cost: f64) {
        self.ensure_reset();
        self.current_daily += cost;
        self.current_monthly += cost;
        let _ = self.save();
    }

    /// Remaining daily budget in USD.
    pub fn remaining_daily(&self) -> f64 {
        (self.daily_limit - self.current_daily).max(0.0)
    }

    /// Remaining monthly budget in USD.
    pub fn remaining_monthly(&self) -> f64 {
        (self.monthly_limit - self.current_monthly).max(0.0)
    }

    /// Reset daily/monthly counters if the day or month has changed.
    fn ensure_reset(&mut self) {
        use chrono::{Datelike, Local};
        let now = Local::now();
        self.ensure_reset_at(now.day(), now.month(), now.year());
    }

    fn ensure_reset_at(&mut self, current_day: u32, current_month: u32, current_year: i32) {
        // Capture before overwriting: the daily check must still see the
        // month/year change (Jan 15 -> Feb 15 keeps the same day number).
        let month_changed =
            current_month != self.last_monthly_reset_month || current_year != self.last_reset_year;
        if month_changed {
            self.current_monthly = 0.0;
            self.last_monthly_reset_month = current_month;
        }
        if month_changed || current_day != self.last_daily_reset_day {
            self.current_daily = 0.0;
            self.last_daily_reset_day = current_day;
        }
        self.last_reset_year = current_year;
    }

    /// Load a BudgetManager from the default persistence file.
    ///
    /// If the file doesn't exist or can't be parsed, returns a default
    /// instance with typical limits ($10/day, $200/month).
    pub fn load() -> Self {
        Self::load_from(budget_file_path())
    }

    /// Load from an explicit persistence path (hermetic test seam, #1198).
    pub fn load_from(path: PathBuf) -> Self {
        match std::fs::read_to_string(&path) {
            Ok(contents) => match serde_json::from_str::<BudgetManager>(&contents) {
                Ok(mut manager) => {
                    manager.persist_path = Some(path);
                    manager.ensure_reset();
                    manager
                }
                Err(_) => BudgetManager {
                    persist_path: Some(path.clone()),
                    ..Self::default()
                },
            },
            Err(_) => {
                let manager = BudgetManager {
                    persist_path: Some(path.clone()),
                    ..Self::default()
                };
                let _ = manager.save();
                manager
            }
        }
    }

    /// Save the current budget state to the persistence file.
    fn save(&self) -> Result<(), String> {
        let path = self.persist_path.clone().unwrap_or_else(budget_file_path);

        // Ensure parent directory exists
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create budget directory: {}", e))?;
        }

        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize budget: {}", e))?;

        std::fs::write(&path, json).map_err(|e| format!("Failed to write budget file: {}", e))?;

        Ok(())
    }

    /// Set the persist path (for testing).
    #[doc(hidden)]
    pub fn with_persist_path(mut self, path: PathBuf) -> Self {
        self.persist_path = Some(path);
        self
    }
}

impl Default for BudgetManager {
    fn default() -> Self {
        Self::new(10.0, 200.0)
    }
}

/// Get the default budget file path: `$KERVAN_HOME/budget.json`, else
/// `<user home>/.kervan/budget.json`, else the empty "no state root" sentinel
/// (reads default, writes fail — never `/tmp` or a relative `.kervan`) (#669).
fn budget_file_path() -> PathBuf {
    crate::brand::state_path("budget.json")
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;

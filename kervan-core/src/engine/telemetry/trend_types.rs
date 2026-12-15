//! Trend analysis types shared by `types` and `trends`.

use serde::{Deserialize, Serialize};

/// Direction of a trend.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TrendDirection {
    /// Metric is increasing.
    Up,
    /// Metric is decreasing.
    Down,
    /// Metric is relatively unchanged.
    Flat,
}

impl std::fmt::Display for TrendDirection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Up => write!(f, "↑"),
            Self::Down => write!(f, "↓"),
            Self::Flat => write!(f, "→"),
        }
    }
}

/// A trend analysis result comparing two time periods.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trend {
    /// The metric being measured (e.g. "turns", "tokens", "cost", "tools").
    pub metric: String,
    /// The value for the current period.
    pub current_value: f64,
    /// The value for the previous period.
    pub previous_value: f64,
    /// Percentage change: ((current - previous) / previous) * 100.
    /// None if previous was 0.
    pub change_pct: Option<f64>,
    /// Direction of the trend.
    pub direction: TrendDirection,
}

impl Trend {
    /// Create a new trend analysis result.
    pub fn new(metric: impl Into<String>, current: f64, previous: f64) -> Self {
        let change_pct = if previous == 0.0 {
            // If current is also 0, flat; otherwise up
            None
        } else {
            Some(((current - previous) / previous) * 100.0)
        };

        let direction = match change_pct {
            None if current > 0.0 => TrendDirection::Up,
            None => TrendDirection::Flat,
            Some(pct) if pct > 5.0 => TrendDirection::Up,
            Some(pct) if pct < -5.0 => TrendDirection::Down,
            _ => TrendDirection::Flat,
        };

        Self {
            metric: metric.into(),
            current_value: current,
            previous_value: previous,
            change_pct,
            direction,
        }
    }

    /// The formatted direction arrow.
    pub fn direction_symbol(&self) -> &str {
        match self.direction {
            TrendDirection::Up => "↑",
            TrendDirection::Down => "↓",
            TrendDirection::Flat => "→",
        }
    }

    /// Human-readable summary line.
    pub fn summary(&self) -> String {
        match self.change_pct {
            Some(pct) => format!(
                "{} {:.0} {}% ({:.1} → {:.1})",
                self.direction_symbol(),
                pct.abs(),
                self.metric,
                self.previous_value,
                self.current_value
            ),
            None => format!(
                "{} {} (0 → {:.1})",
                self.direction_symbol(),
                self.metric,
                self.current_value
            ),
        }
    }
}

use serde::{Deserialize, Serialize};

/// Optional filter/cursor parameters for `telemetryEvents` (#800).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TelemetryEventsParams {
    #[serde(default)]
    pub count: Option<u32>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub since: Option<i64>,
}

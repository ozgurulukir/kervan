//! Keyset cursor parsing for `telemetryEvents` pagination (#800, split #1167).

/// Parsed keyset cursor `<timestamp>:<kind_rank>:<row_id>`.
/// `kind_rank`: 1 = tool_health event, 0 = turn event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CursorKey {
    pub(super) timestamp: i64,
    pub(super) kind_rank: u8,
    pub(super) id: i64,
}

impl CursorKey {
    pub(super) fn parse(raw: &str) -> Result<Self, String> {
        let mut parts = raw.split(':');
        let (Some(ts), Some(rank), Some(id), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err("Invalid telemetry cursor: expected '<ts>:<kind>:<id>'".to_string());
        };
        let timestamp = ts
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0)
            .ok_or_else(|| "Invalid telemetry cursor timestamp".to_string())?;
        let kind_rank = rank
            .parse::<u8>()
            .ok()
            .filter(|r| *r <= 1)
            .ok_or_else(|| "Invalid telemetry cursor kind".to_string())?;
        let id = id
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0)
            .ok_or_else(|| "Invalid telemetry cursor id".to_string())?;
        Ok(Self {
            timestamp,
            kind_rank,
            id,
        })
    }

    pub(super) fn encode(self) -> String {
        format!("{}:{}:{}", self.timestamp, self.kind_rank, self.id)
    }

    pub(super) fn sort_tuple(self) -> (i64, u8, i64) {
        (self.timestamp, self.kind_rank, self.id)
    }
}

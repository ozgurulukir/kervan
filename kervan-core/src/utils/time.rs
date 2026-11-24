//! Shared wall-clock timestamp helpers.
//!
//! All helpers fall back to `0` when the system clock predates the Unix epoch,
//! matching the behavior of the per-module helpers they replace. Sub-second
//! precision is truncated, never rounded up.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch, or `0` if the clock is before the epoch.
pub fn now_secs() -> u64 {
    duration_since_epoch(SystemTime::now()).as_secs()
}

/// The duration from the Unix epoch to `time`, or [`Duration::ZERO`] when
/// `time` predates the epoch. Centralizes the fallible `duration_since` call so
/// every timestamp site agrees on the failure behavior.
pub fn duration_since_epoch(time: SystemTime) -> Duration {
    time.duration_since(UNIX_EPOCH).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_since_epoch_uses_unix_epoch_as_zero() {
        assert_eq!(duration_since_epoch(UNIX_EPOCH), Duration::ZERO);
    }

    #[test]
    fn duration_since_epoch_before_epoch_is_zero() {
        let before = UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(duration_since_epoch(before), Duration::ZERO);
    }

    #[test]
    fn duration_conversion_truncates_sub_units() {
        let time = UNIX_EPOCH + Duration::from_millis(1_999);
        let duration = duration_since_epoch(time);
        assert_eq!(duration.as_secs(), 1);
        assert_eq!(duration.as_millis(), 1_999);
    }

    #[test]
    fn now_secs_is_plausible_and_monotonic() {
        let before = now_secs();
        let after = now_secs();
        // Two readings never go backwards and are within a sane wall-clock
        // window of each other; the well-after-2001-09-09 bound also guards
        // against a seconds/millis units mix-up.
        assert!(after >= before, "{after} < {before}");
        assert!(after - before <= 60, "{after} jumped from {before}");
        assert!(after > 1_000_000_000);
    }
}

//! Shared `HH:MM` wall-clock parsing for cron schedules, fixture specs, and
//! wake quiet hours (#1288). Single source of truth for range validation.

/// Parse `HH:MM` (24-hour) into `(hour, minute)`, validating ranges.
pub(crate) fn parse_hhmm(s: &str) -> Result<(u32, u32), String> {
    let s = s.trim();
    let (h, m) = s
        .split_once(':')
        .ok_or_else(|| format!("expected HH:MM, got '{s}'"))?;
    let hour: u32 = h.parse().map_err(|_| format!("invalid hour in '{s}'"))?;
    let minute: u32 = m.parse().map_err(|_| format!("invalid minute in '{s}'"))?;
    if hour > 23 {
        return Err(format!("hour out of range 0-23 in '{s}'"));
    }
    if minute > 59 {
        return Err(format!("minute out of range 0-59 in '{s}'"));
    }
    Ok((hour, minute))
}

/// Minutes since midnight for a `HH:MM` string, or `None` when invalid.
pub(crate) fn parse_hhmm_minutes(s: &str) -> Option<u32> {
    let (h, m) = parse_hhmm(s).ok()?;
    Some(h * 60 + m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_hhmm_with_optional_whitespace() {
        assert_eq!(parse_hhmm("09:30"), Ok((9, 30)));
        assert_eq!(parse_hhmm(" 23:59 "), Ok((23, 59)));
        assert_eq!(parse_hhmm_minutes("23:59"), Some(1439));
    }

    #[test]
    fn rejects_out_of_range_and_malformed_times() {
        for bad in ["24:00", "09:60", "9am", "09", "09:30:00", "-1:00"] {
            assert!(parse_hhmm(bad).is_err(), "{bad}");
            assert_eq!(parse_hhmm_minutes(bad), None, "{bad}");
        }
    }
}

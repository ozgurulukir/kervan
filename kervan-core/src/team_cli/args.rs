//! CLI flag and argument parsing utilities.

pub fn unknown_flag_err(flag: &str, accepted: &[&str]) -> String {
    format!(
        "Unknown flag: '{}'. Valid flags: {}",
        flag,
        accepted.join(", ")
    )
}

pub fn flag_value(args: &[String], flag: &str, i: usize) -> Result<String, String> {
    match args.get(i + 1) {
        Some(v) if !v.starts_with('-') => Ok(v.clone()),
        _ => Err(format!(
            "'{}' requires a value (got another flag or nothing)",
            flag
        )),
    }
}

pub fn parse_duration_to_days(s: &str) -> Result<u32, String> {
    let trimmed = s.trim().to_lowercase();
    if trimmed.ends_with('d') {
        let val = trimmed.trim_end_matches('d').trim();
        val.parse::<u32>()
            .map_err(|e| format!("Invalid days in duration '{}': {}", s, e))
    } else if trimmed.ends_with('w') {
        let val = trimmed.trim_end_matches('w').trim();
        let weeks = val
            .parse::<u32>()
            .map_err(|e| format!("Invalid weeks in duration '{}': {}", s, e))?;
        weeks
            .checked_mul(7)
            .ok_or_else(|| format!("Duration '{}' exceeds maximum supported days", s))
    } else if trimmed.ends_with('h') {
        let val = trimmed.trim_end_matches('h').trim();
        let hours = val
            .parse::<u32>()
            .map_err(|e| format!("Invalid hours in duration '{}': {}", s, e))?;
        Ok(hours.div_ceil(24))
    } else {
        trimmed
            .parse::<u32>()
            .map_err(|e| format!("Invalid duration '{}': {}", s, e))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_duration_to_days;

    #[test]
    fn parses_days_weeks_and_hours() {
        assert_eq!(parse_duration_to_days("7d").unwrap(), 7);
        assert_eq!(parse_duration_to_days("2w").unwrap(), 14);
        assert_eq!(parse_duration_to_days("24h").unwrap(), 1);
        assert_eq!(parse_duration_to_days("30").unwrap(), 30);
    }

    #[test]
    fn weeks_overflow_returns_descriptive_error() {
        let err = parse_duration_to_days("613566757w").unwrap_err();
        assert!(err.contains("exceeds maximum supported days"), "{err}");
    }
}

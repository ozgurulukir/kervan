use super::time_parse::parse_hhmm;
use chrono::Datelike;

/// All wall-clock schedules are evaluated in UTC (#461 finding 2).
pub const SCHEDULE_TIMEZONE_NOTE: &str = "schedules run in UTC";

/// How often the scheduler wakes up to check whether jobs are due.
pub(super) const CRON_TICK_INTERVAL_SECS: u64 = 30;

/// Parsed schedule for internal use.
#[derive(Debug)]
pub(super) enum Schedule {
    Interval(u64),
    Daily { hour: u32, minute: u32 },
    Weekly { day: u32, hour: u32, minute: u32 },
}

/// Most recent occurrence of a daily/weekly window at or before `now` (UTC), in epoch seconds.
pub(super) fn latest_window_occurrence(
    spec: &Schedule,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<u64> {
    let (target_dow, hour, minute) = match spec {
        Schedule::Daily { hour, minute } => (None, *hour, *minute),
        Schedule::Weekly { day, hour, minute } => (Some(*day), *hour, *minute),
        Schedule::Interval(_) => return None,
    };
    let today = now.date_naive();
    let window_time = |date: chrono::NaiveDate| {
        date.and_hms_opt(hour, minute, 0)
            .map(|d| d.and_utc().timestamp() as u64)
    };
    let today_dow = now.weekday().num_days_from_monday();
    let today_matches = target_dow.is_none_or(|dow| dow == today_dow);
    if today_matches {
        if let Some(ts) = window_time(today) {
            if ts <= now.timestamp() as u64 {
                return Some(ts);
            }
        }
    }
    let days_back = match target_dow {
        None => 1,
        Some(dow) => ((today_dow + 7 - dow) % 7).max(1),
    };
    window_time(today - chrono::Duration::days(days_back as i64))
}

/// Whether a daily/weekly window is due with catch-up (#461 finding 2).
pub(super) fn window_is_due(
    last_run: Option<&str>,
    spec: &Schedule,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(occurrence) = latest_window_occurrence(spec, now) else {
        return false;
    };
    match last_run {
        None => now.timestamp() as u64 - occurrence <= CRON_TICK_INTERVAL_SECS,
        Some(ts) => match chrono::DateTime::parse_from_rfc3339(ts) {
            Ok(parsed) => (parsed.with_timezone(&chrono::Utc).timestamp() as u64) < occurrence,
            Err(_) => true,
        },
    }
}

pub(super) fn parse_schedule(s: &str) -> Result<Schedule, String> {
    let s = s.trim().to_lowercase();
    if let Some(rest) = s.strip_prefix("every ") {
        let secs = parse_duration(rest)?;
        if secs < 60 {
            return Err("Minimum interval is 60 seconds".to_string());
        }
        return Ok(Schedule::Interval(secs));
    }
    if let Some(time) = s.strip_prefix("daily ") {
        let (hour, minute) = parse_hhmm(time)?;
        return Ok(Schedule::Daily { hour, minute });
    }
    if let Some(stripped) = s.strip_prefix("weekly ") {
        let parts: Vec<&str> = stripped.split_whitespace().collect();
        if parts.len() != 2 {
            return Err("Expected: weekly <day> <HH:MM>".to_string());
        }
        let (hour, minute) = parse_hhmm(parts[1])?;
        return Ok(Schedule::Weekly {
            day: parse_day(parts[0])?,
            hour,
            minute,
        });
    }
    Err(format!(
        "Unknown schedule format: '{}'. Use: every <duration>, daily <HH:MM>, weekly <day> <HH:MM>",
        s
    ))
}

fn parse_duration(s: &str) -> Result<u64, String> {
    let mut total: u64 = 0;
    let mut num_buf = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num_buf.push(c);
        } else {
            let n: u64 = num_buf
                .parse()
                .map_err(|_| format!("Invalid number in duration: {}", s))?;
            num_buf.clear();
            let mult = match c {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86400,
                _ => return Err(format!("Unknown duration unit: {}", c)),
            };
            total = total
                .checked_add(
                    n.checked_mul(mult)
                        .ok_or_else(|| format!("Duration is too large: {s}"))?,
                )
                .ok_or_else(|| format!("Duration is too large: {s}"))?;
        }
    }
    if !num_buf.is_empty() {
        return Err(format!(
            "Missing unit for '{}' in duration '{}'; use s, m, h or d",
            num_buf, s
        ));
    }
    if total == 0 {
        return Err("Duration cannot be zero".to_string());
    }
    Ok(total)
}

fn parse_day(s: &str) -> Result<u32, String> {
    match s {
        "mon" | "monday" => Ok(0),
        "tue" | "tuesday" => Ok(1),
        "wed" | "wednesday" => Ok(2),
        "thu" | "thursday" => Ok(3),
        "fri" | "friday" => Ok(4),
        "sat" | "saturday" => Ok(5),
        "sun" | "sunday" => Ok(6),
        _ => Err(format!("Unknown day: {}", s)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_catchup_and_fresh_daily_and_weekly() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T09:37:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let daily = Schedule::Daily { hour: 9, minute: 0 };
        assert!(window_is_due(Some("2026-01-01T09:00:30Z"), &daily, now));
        assert!(!window_is_due(Some("2026-01-02T09:05:00Z"), &daily, now));
        assert!(!window_is_due(None, &daily, now));
        let just_after = chrono::DateTime::parse_from_rfc3339("2026-01-02T09:00:10Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(window_is_due(None, &daily, just_after));

        let fri = chrono::DateTime::parse_from_rfc3339("2026-01-02T10:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let weekly = Schedule::Weekly {
            day: 0,
            hour: 8,
            minute: 0,
        };
        assert!(window_is_due(Some("2025-12-28T00:00:00Z"), &weekly, fri));
        assert!(!window_is_due(Some("2025-12-29T08:30:00Z"), &weekly, fri));
    }

    #[test]
    fn unitless_durations_are_rejected() {
        for bad in ["every 10", "every 10s5", "every 1h30"] {
            assert!(parse_schedule(bad).is_err(), "{bad} must require units");
        }
        assert!(parse_schedule("every 1h30m").is_ok());
    }

    #[test]
    fn weekly_occurrence_uses_monday_based_weekday() {
        let fri = chrono::DateTime::parse_from_rfc3339("2026-01-02T10:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let monday = Schedule::Weekly {
            day: 0,
            hour: 8,
            minute: 0,
        };
        let ts = latest_window_occurrence(&monday, fri).unwrap();
        let date = chrono::DateTime::from_timestamp(ts as i64, 0)
            .unwrap()
            .to_rfc3339();
        assert_eq!(date, "2025-12-29T08:00:00+00:00");
    }
}

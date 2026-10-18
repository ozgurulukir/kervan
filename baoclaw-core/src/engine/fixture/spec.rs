//! Declarative fixture spec model + schedule math (Plan 24D slice D1a).
//!
//! Pure data + pure functions: parsing, validation, and the `next_due` /
//! `is_due` schedule calculus. No clock reads and no I/O — callers pass
//! `now_utc` so schedules are deterministically testable.

use chrono::{DateTime, Duration as ChronoDuration, LocalResult, NaiveTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

/// Maximum fixture `id` length. The minted governance chain id is
/// `sched:<id>:<millis>`, and the drain-site extraction gate
/// (`fixture::router::is_minted_chain`) only accepts labels up to this
/// width — a longer id would mint a chain the drain site refuses to
/// recognize, silently disabling the hop breaker for that fixture (every
/// re-entry extracts as `None` and starts a fresh chain). Validation and
/// extraction therefore share one constant.
pub const MAX_ID_LEN: usize = 64;

/// Per-fixture budget caps (24D governance, model only in D1a).
///
/// The deterministic loop enforces these in code — the LLM can never spend
/// past a cap, no matter what a rendered fixture template suggests.
/// `max_tokens` / `max_cost_usd` become per-agent policy caps at dispatch
/// (see `fixture_dispatch::build_team_spec`); `max_hops` bounds fixture→
/// fixture hop *chains* in the engine's cycle breaker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BudgetCap {
    /// Maximum tokens the fixture session may burn. `None` = uncapped
    /// (the team policy default still applies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Maximum USD cost for one fixture run. `None` = uncapped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<f64>,
    /// Maximum visits within ONE trigger chain before the cycle breaker
    /// fires (see `engine::HopTracker`). Fresh schedule fires and fresh
    /// trigger events each start their own chain and never trip this —
    /// only fixture→fixture re-entries under the same chain accumulate.
    /// Defaults to 4.
    #[serde(default = "default_budget_max_hops")]
    pub max_hops: u8,
}

fn default_budget_max_hops() -> u8 {
    4
}

impl Default for BudgetCap {
    fn default() -> Self {
        Self {
            max_tokens: None,
            max_cost_usd: None,
            max_hops: default_budget_max_hops(),
        }
    }
}

/// Where a fixture's output goes and how it is classified (24D router input).
///
/// Consumed by `fixture::router` at the post-dispatch delivery slot:
/// `mailbox_to` resolves to this node (`self-operator`, or the `operator` /
/// `self` spellings) or a pinned peer alias/URN; free-form `message_type`
/// values map onto the closed, tier-gated `MailboxMessageType` enum with the
/// raw value preserved as payload metadata.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OutputContract {
    /// Mailbox destination: an alias, a peer URN, or `self-operator` for the
    /// human operator's inbox (`operator` / `self` are accepted spellings of
    /// the same loopback). Unresolvable destinations fail closed — the
    /// delivery is dropped (best-effort), the run keeps its outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox_to: Option<String>,
    /// Free-form message type for the router table (e.g. `brief`, `triage`,
    /// `digest`). Not a mailbox enum member: the router maps it onto the
    /// closed, tier-gated `MailboxMessageType` (artifact ref present →
    /// `deliverable_ready`, else `context_handoff`) and preserves the raw
    /// value as envelope metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_type: Option<String>,
    /// Quiet hours `(start_hour, end_hour)` in UTC — the window during which
    /// this fixture must NOT deliver to a human channel. `end` may be `<`
    /// `start` (spans midnight). Hours are 0..=23.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<(u8, u8)>,
}

/// Schedule shapes, deserialized from single-key JSON objects:
/// `{"daily_at":"09:05"}`, `{"every_hours":6}`, `{"every_minutes":30}`.
/// `daily_at` additionally accepts an optional IANA `tz` key —
/// `{"daily_at":"08:30","tz":"Europe/Istanbul"}` — resolving the wall time
/// in that zone each evaluation; without `tz` the time is UTC (issue #192).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleSpec {
    /// Every day at HH:MM in `tz` (`None` = UTC).
    DailyAt(u8, u8, Option<Tz>),
    /// Every N hours, anchored on the fixture's last run.
    EveryHours(u16),
    /// Every N minutes, anchored on the fixture's last run.
    EveryMinutes(u16),
}

impl Serialize for ScheduleSpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serde_json::Map::new();
        match *self {
            ScheduleSpec::DailyAt(h, m, tz) => {
                map.insert(
                    "daily_at".to_string(),
                    serde_json::Value::String(format!("{h:02}:{m:02}")),
                );
                if let Some(tz) = tz {
                    map.insert(
                        "tz".to_string(),
                        serde_json::Value::String(tz.name().to_string()),
                    );
                }
            }
            ScheduleSpec::EveryHours(n) => {
                map.insert("every_hours".to_string(), serde_json::Value::from(n));
            }
            ScheduleSpec::EveryMinutes(n) => {
                map.insert("every_minutes".to_string(), serde_json::Value::from(n));
            }
        }
        serde_json::Value::Object(map).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ScheduleSpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            DailyAt {
                daily_at: String,
                #[serde(default)]
                tz: Option<String>,
            },
            EveryHours {
                every_hours: u16,
            },
            EveryMinutes {
                every_minutes: u16,
            },
        }
        let raw = Raw::deserialize(deserializer)?;
        Ok(match raw {
            Raw::DailyAt { daily_at, tz } => {
                let (h, m) = parse_hhmm(&daily_at)
                    .map_err(|e| serde::de::Error::custom(format!("invalid daily_at: {e}")))?;
                let tz = match tz {
                    None => None,
                    Some(name) => Some(name.parse::<Tz>().map_err(|_| {
                        serde::de::Error::custom(format!(
                            "invalid tz '{name}': expected an IANA time zone name (e.g. Europe/Istanbul)"
                        ))
                    })?),
                };
                ScheduleSpec::DailyAt(h, m, tz)
            }
            Raw::EveryHours { every_hours } => {
                if every_hours == 0 {
                    return Err(serde::de::Error::custom("every_hours must be >= 1"));
                }
                ScheduleSpec::EveryHours(every_hours)
            }
            Raw::EveryMinutes { every_minutes } => {
                if every_minutes == 0 {
                    return Err(serde::de::Error::custom("every_minutes must be >= 1"));
                }
                ScheduleSpec::EveryMinutes(every_minutes)
            }
        })
    }
}

/// Trigger shapes (event-driven fixtures). `{"mailbox_delivered":{}}` fires
/// when a mailbox message is delivered; `{"wake":{}}` on an explicit wake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerSpec {
    /// Fire when a mailbox message is delivered (24B gate).
    MailboxDelivered,
    /// Fire on an explicit wake subscription.
    Wake,
}

impl TriggerSpec {
    /// Stable key used in feed reasons and trigger-chain ids.
    pub fn key(&self) -> &'static str {
        match self {
            TriggerSpec::MailboxDelivered => "mailbox_delivered",
            TriggerSpec::Wake => "wake",
        }
    }
}

impl Serialize for TriggerSpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serde_json::Map::new();
        map.insert(
            self.key().to_string(),
            serde_json::Value::Object(serde_json::Map::new()),
        );
        serde_json::Value::Object(map).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TriggerSpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            MailboxDelivered {
                mailbox_delivered: serde_json::Value,
            },
            Wake {
                wake: serde_json::Value,
            },
        }
        let raw = Raw::deserialize(deserializer)?;
        Ok(match raw {
            Raw::MailboxDelivered { mailbox_delivered } => {
                let _ = mailbox_delivered; // marker shape only ({}), no payload
                TriggerSpec::MailboxDelivered
            }
            Raw::Wake { wake } => {
                let _ = wake; // marker shape only ({}), no payload
                TriggerSpec::Wake
            }
        })
    }
}

/// One declarative fixture: the full WHO/WHAT/WHEN contract for a
/// system-managed cognitive loop run.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FixtureSpec {
    /// Kebab-case identifier (`morning-brief`). Unique across the registry.
    #[serde(default)]
    pub id: String,
    /// Time-based schedule. Mutually optional with `trigger` — but a fixture
    /// must declare at least one of the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleSpec>,
    /// Event-based trigger. Mutually optional with `schedule`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<TriggerSpec>,
    /// Allowed tool names for the fixture session, enforced per-agent via
    /// the executor's `allowed_tools` policy. Registry names (`mailbox`,
    /// `CatalogTool`, `WebSearchTool`, …); an empty list = unrestricted.
    #[serde(default)]
    pub toolbelt: Vec<String>,
    /// Prompt template: inline text, or a `file:` path reference.
    #[serde(default)]
    pub template: String,
    /// Budget caps enforced by the deterministic loop.
    #[serde(default)]
    pub budget: BudgetCap,
    /// Output routing contract (mailbox destination, message type, quiet
    /// hours).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_contract: Option<OutputContract>,
}

/// Parses `HH:MM` (UTC) into `(hour, minute)`, validating ranges.
fn parse_hhmm(s: &str) -> Result<(u8, u8), String> {
    let (h, m) = s
        .split_once(':')
        .ok_or_else(|| format!("expected HH:MM, got '{s}'"))?;
    let hour: u8 = h.parse().map_err(|_| format!("invalid hour in '{s}'"))?;
    let minute: u8 = m.parse().map_err(|_| format!("invalid minute in '{s}'"))?;
    if hour > 23 {
        return Err(format!("hour out of range 0-23 in '{s}'"));
    }
    if minute > 59 {
        return Err(format!("minute out of range 0-59 in '{s}'"));
    }
    Ok((hour, minute))
}

/// Kebab-case id check: lowercase alphanumeric segments joined by `-`, no
/// leading/trailing/double dashes.
fn is_kebab_case(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Semantic validation applied after JSON parsing (parse errors and
/// validation errors surface as separate skip reasons in `LoadReport`).
pub fn validate_fixture(spec: &FixtureSpec) -> Result<(), String> {
    if !is_kebab_case(&spec.id) {
        return Err(format!(
            "id must be non-empty kebab-case, got '{}'",
            spec.id
        ));
    }
    if spec.id.len() > MAX_ID_LEN {
        return Err(format!(
            "id must be at most {MAX_ID_LEN} chars, got '{}' ({} chars): the minted chain \
             id 'sched:<id>:<millis>' must stay inside the drain-site extraction shape or \
             the hop breaker never recognizes re-entries",
            spec.id,
            spec.id.len()
        ));
    }
    if spec.template.trim().is_empty() {
        return Err("template must be non-empty (inline text or file: path)".to_string());
    }
    if spec.schedule.is_none() && spec.trigger.is_none() {
        return Err("fixture must declare at least one of schedule/trigger".to_string());
    }
    if spec.toolbelt.iter().any(|t| t.trim().is_empty()) {
        return Err("toolbelt entries must be non-empty tool names".to_string());
    }
    if spec.budget.max_hops == 0 {
        // max_hops bounds visits within one trigger chain; a fresh fire is
        // itself visit #1, so 0 would make the fixture permanently unfirable.
        return Err("budget.max_hops must be >= 1".to_string());
    }
    if let Some(contract) = &spec.output_contract {
        if let Some((start, end)) = contract.quiet_hours {
            if start > 23 || end > 23 {
                return Err(format!(
                    "quiet_hours hours must be 0-23, got ({start},{end})"
                ));
            }
        }
        if let Some(to) = &contract.mailbox_to {
            if to.trim().is_empty() {
                return Err("output_contract.mailbox_to must be non-empty".to_string());
            }
        }
    }
    Ok(())
}

/// Resolves a local wall time in `tz` to a UTC instant. Ambiguous local
/// times (DST fall-back repeats) take the EARLIER occurrence; local times
/// inside a spring-forward gap (which never occur on the wall clock) are
/// projected with the offset in force one day earlier, i.e. they fire at
/// the first instant after the gap. Both conventions are deterministic so
/// `next_due` stays a pure function.
fn local_wall_time_to_utc(tz: Tz, naive_local: chrono::NaiveDateTime) -> DateTime<Utc> {
    match tz.from_local_datetime(&naive_local) {
        LocalResult::Single(dt) => dt.with_timezone(&Utc),
        LocalResult::Ambiguous(earliest, _latest) => earliest.with_timezone(&Utc),
        LocalResult::None => {
            let ref_naive = naive_local - ChronoDuration::days(1);
            let offset_secs = match tz.from_local_datetime(&ref_naive) {
                LocalResult::Single(dt) => dt.offset().fix().local_minus_utc(),
                LocalResult::Ambiguous(a, _) => a.offset().fix().local_minus_utc(),
                LocalResult::None => 0,
            };
            Utc.from_utc_datetime(&(naive_local - ChronoDuration::seconds(i64::from(offset_secs))))
        }
    }
}

/// First schedule occurrence strictly after `now_utc` (pure; no clock reads).
///
/// - `DailyAt(h, m, tz)`: today at h:m in `tz` (`None` = UTC), or tomorrow
///   if that instant is not strictly in the future. The strict-`>` rule is
///   the anti-double-fire guarantee: when the scheduler records
///   `last_run == fire instant`, `next_due(last_run)` rolls over to the
///   next day instead of refiring.
/// - `EveryHours(n)` / `EveryMinutes(n)`: `now_utc + interval` (interval
///   schedules are anchored on the caller's reference instant — pass
///   `last_run` as `now_utc` to compute the next due from the last run).
///
/// Degenerate `DailyAt` components (constructed directly, out of 0-23/0-59
/// range — impossible via JSON parsing) fall back to `now_utc + 1 day`: the
/// fixture never silently fires "immediately".
pub fn next_due(schedule: &ScheduleSpec, now_utc: DateTime<Utc>) -> DateTime<Utc> {
    match *schedule {
        ScheduleSpec::DailyAt(h, m, tz) => {
            let Some(time) = NaiveTime::from_hms_opt(u32::from(h), u32::from(m), 0) else {
                return now_utc + ChronoDuration::days(1);
            };
            let Some(tz) = tz else {
                let today_due = Utc.from_utc_datetime(&now_utc.date_naive().and_time(time));
                if today_due > now_utc {
                    return today_due;
                }
                return Utc.from_utc_datetime(
                    &(now_utc.date_naive() + ChronoDuration::days(1)).and_time(time),
                );
            };
            let today_local = now_utc.with_timezone(&tz).date_naive();
            let today_due = local_wall_time_to_utc(tz, today_local.and_time(time));
            if today_due > now_utc {
                today_due
            } else {
                let tomorrow_local = today_local + ChronoDuration::days(1);
                local_wall_time_to_utc(tz, tomorrow_local.and_time(time))
            }
        }
        ScheduleSpec::EveryHours(n) => now_utc + ChronoDuration::hours(i64::from(n)),
        ScheduleSpec::EveryMinutes(n) => now_utc + ChronoDuration::minutes(i64::from(n)),
    }
}

/// Whether a fixture is due at `now`, given its optional schedule and last
/// recorded run.
///
/// - Schedule `None` → never due (time-based gate absent).
/// - `last_run` `None` → due immediately (first run, mirroring the
///   memory-cleanup scheduler's "due before first run" convention; a
///   `daily_at` fixture therefore fires once at enable time, quiet hours
///   permitting, before settling into its daily slot).
/// - Otherwise due when `next_due(schedule, last_run) <= now`.
pub fn is_due(
    schedule: Option<&ScheduleSpec>,
    last_run: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let Some(schedule) = schedule else {
        return false;
    };
    match last_run {
        None => true,
        Some(last) => next_due(schedule, last) <= now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    // ---------- spec parsing ----------

    #[test]
    fn parses_daily_at_shape() {
        let spec: ScheduleSpec = serde_json::from_str(r#"{"daily_at":"09:05"}"#).unwrap();
        assert_eq!(spec, ScheduleSpec::DailyAt(9, 5, None));
    }

    #[test]
    fn parses_every_hours_shape() {
        let spec: ScheduleSpec = serde_json::from_str(r#"{"every_hours":6}"#).unwrap();
        assert_eq!(spec, ScheduleSpec::EveryHours(6));
    }

    #[test]
    fn parses_every_minutes_shape() {
        let spec: ScheduleSpec = serde_json::from_str(r#"{"every_minutes":30}"#).unwrap();
        assert_eq!(spec, ScheduleSpec::EveryMinutes(30));
    }

    #[test]
    fn rejects_bad_daily_at_and_zero_intervals() {
        assert!(serde_json::from_str::<ScheduleSpec>(r#"{"daily_at":"24:00"}"#).is_err());
        assert!(serde_json::from_str::<ScheduleSpec>(r#"{"daily_at":"09:60"}"#).is_err());
        assert!(serde_json::from_str::<ScheduleSpec>(r#"{"daily_at":"9am"}"#).is_err());
        assert!(serde_json::from_str::<ScheduleSpec>(r#"{"every_hours":0}"#).is_err());
        assert!(serde_json::from_str::<ScheduleSpec>(r#"{"every_minutes":0}"#).is_err());
    }

    #[test]
    fn schedule_roundtrips_through_json() {
        for spec in [
            ScheduleSpec::DailyAt(9, 5, None),
            ScheduleSpec::DailyAt(23, 59, None),
            ScheduleSpec::EveryHours(6),
            ScheduleSpec::EveryMinutes(30),
        ] {
            let json = serde_json::to_string(&spec).unwrap();
            let back: ScheduleSpec = serde_json::from_str(&json).unwrap();
            assert_eq!(spec, back, "roundtrip failed for {json}");
        }
    }

    #[test]
    fn parses_trigger_shapes() {
        let m: TriggerSpec = serde_json::from_str(r#"{"mailbox_delivered":{}}"#).unwrap();
        assert_eq!(m, TriggerSpec::MailboxDelivered);
        let w: TriggerSpec = serde_json::from_str(r#"{"wake":{}}"#).unwrap();
        assert_eq!(w, TriggerSpec::Wake);
        assert!(serde_json::from_str::<TriggerSpec>(r#"{"nonsense":{}}"#).is_err());
        assert_eq!(m.key(), "mailbox_delivered");
        assert_eq!(w.key(), "wake");
    }

    #[test]
    fn parses_full_spec_with_budget_defaults_and_output_contract() {
        let json = r#"{
            "id": "morning-brief",
            "schedule": {"daily_at": "07:30"},
            "toolbelt": ["mailbox", "research"],
            "template": "file:templates/brief.md",
            "output_contract": {
                "mailbox_to": "self-operator",
                "message_type": "brief",
                "quiet_hours": [23, 7]
            }
        }"#;
        let spec: FixtureSpec = serde_json::from_str(json).unwrap();
        assert_eq!(spec.id, "morning-brief");
        assert_eq!(spec.schedule, Some(ScheduleSpec::DailyAt(7, 30, None)));
        assert!(spec.trigger.is_none());
        assert_eq!(
            spec.toolbelt,
            vec!["mailbox".to_string(), "research".to_string()]
        );
        assert_eq!(spec.template, "file:templates/brief.md");
        // Budget defaults: no token/cost caps, max_hops 4.
        assert_eq!(spec.budget, BudgetCap::default());
        assert_eq!(spec.budget.max_hops, 4);
        assert_eq!(spec.budget.max_tokens, None);
        assert_eq!(spec.budget.max_cost_usd, None);
        let contract = spec.output_contract.expect("contract present");
        assert_eq!(contract.mailbox_to.as_deref(), Some("self-operator"));
        assert_eq!(contract.message_type.as_deref(), Some("brief"));
        assert_eq!(contract.quiet_hours, Some((23, 7)));
    }

    #[test]
    fn parses_wake_triggered_spec() {
        let json = r#"{
            "id": "mailbox-duty",
            "trigger": {"mailbox_delivered": {}},
            "template": "Triage the inbox.",
            "budget": {"max_tokens": 50000, "max_cost_usd": 0.5, "max_hops": 2}
        }"#;
        let spec: FixtureSpec = serde_json::from_str(json).unwrap();
        assert_eq!(spec.trigger, Some(TriggerSpec::MailboxDelivered));
        assert!(spec.schedule.is_none());
        assert_eq!(spec.budget.max_tokens, Some(50_000));
        assert_eq!(spec.budget.max_cost_usd, Some(0.5));
        assert_eq!(spec.budget.max_hops, 2);
    }

    // ---------- next_due / is_due ----------

    #[test]
    fn daily_at_rolls_over_to_tomorrow_when_past() {
        let sched = ScheduleSpec::DailyAt(9, 5, None);
        // 10:00 on Oct 15 → next occurrence is Oct 16 09:05.
        assert_eq!(
            next_due(&sched, utc(2026, 10, 15, 10, 0, 0)),
            utc(2026, 10, 16, 9, 5, 0)
        );
        // Exactly at the fire instant → strictly-after rule rolls over.
        assert_eq!(
            next_due(&sched, utc(2026, 10, 15, 9, 5, 0)),
            utc(2026, 10, 16, 9, 5, 0)
        );
    }

    #[test]
    fn daily_at_stays_today_when_time_in_future() {
        let sched = ScheduleSpec::DailyAt(9, 5, None);
        assert_eq!(
            next_due(&sched, utc(2026, 10, 15, 8, 0, 0)),
            utc(2026, 10, 15, 9, 5, 0)
        );
    }

    #[test]
    fn every_n_is_due_from_last_run() {
        let sched = ScheduleSpec::EveryHours(6);
        let last = utc(2026, 10, 15, 12, 0, 0);
        // 17:59: not yet 6h after last run.
        assert!(!is_due(
            Some(&sched),
            Some(last),
            utc(2026, 10, 15, 17, 59, 59)
        ));
        // 18:00: due exactly.
        assert!(is_due(
            Some(&sched),
            Some(last),
            utc(2026, 10, 15, 18, 0, 0)
        ));

        let minutes = ScheduleSpec::EveryMinutes(30);
        let last = utc(2026, 10, 15, 12, 0, 0);
        assert!(!is_due(
            Some(&minutes),
            Some(last),
            utc(2026, 10, 15, 12, 29, 59)
        ));
        assert!(is_due(
            Some(&minutes),
            Some(last),
            utc(2026, 10, 15, 12, 30, 0)
        ));
        assert_eq!(next_due(&minutes, last), utc(2026, 10, 15, 12, 30, 0));
    }

    #[test]
    fn none_schedule_is_never_due() {
        let now = utc(2026, 10, 15, 9, 0, 0);
        assert!(!is_due(None, None, now));
        assert!(!is_due(None, Some(now), now));
    }

    #[test]
    fn no_last_run_means_first_run_due() {
        let sched = ScheduleSpec::DailyAt(23, 0, None);
        assert!(is_due(Some(&sched), None, utc(2026, 10, 15, 5, 0, 0)));
    }

    // ---------- validation ----------

    #[test]
    fn validation_rejects_empty_id_template_and_gateless_fixture() {
        let base = || FixtureSpec {
            id: "ok-fixture".to_string(),
            schedule: Some(ScheduleSpec::DailyAt(9, 0, None)),
            trigger: None,
            toolbelt: vec![],
            template: "hello".to_string(),
            budget: BudgetCap::default(),
            output_contract: None,
        };
        let mut spec = base();
        spec.id = String::new();
        assert!(validate_fixture(&spec).is_err());
        spec.id = "Not_Kebab!".to_string();
        assert!(validate_fixture(&spec).is_err());
        spec.id = "-leading".to_string();
        assert!(validate_fixture(&spec).is_err());

        let mut spec = base();
        spec.template = "   ".to_string();
        assert!(validate_fixture(&spec).is_err());

        let mut spec = base();
        spec.schedule = None;
        assert!(validate_fixture(&spec).is_err());
        // Trigger alone satisfies the gate.
        spec.trigger = Some(TriggerSpec::Wake);
        assert!(validate_fixture(&spec).is_ok());

        let mut spec = base();
        spec.toolbelt = vec!["read".to_string(), "  ".to_string()];
        assert!(validate_fixture(&spec).is_err());

        let mut spec = base();
        spec.budget.max_hops = 0; // a fresh fire is visit #1: 0 can never fire
        assert!(validate_fixture(&spec).is_err());
        spec.budget.max_hops = 1;
        assert!(validate_fixture(&spec).is_ok());

        let mut spec = base();
        spec.output_contract = Some(OutputContract {
            quiet_hours: Some((24, 7)),
            ..OutputContract::default()
        });
        assert!(validate_fixture(&spec).is_err());
        spec.output_contract = Some(OutputContract {
            quiet_hours: Some((23, 7)), // spans midnight: valid
            ..OutputContract::default()
        });
        assert!(validate_fixture(&spec).is_ok());
    }

    #[test]
    fn validation_caps_id_at_the_minted_chain_label_width() {
        // Minted chains are `sched:<id>:<millis>`; the drain-site extraction
        // gate caps the label at MAX_ID_LEN. A longer id would mint a chain
        // the drain site refuses to recognize, silently disabling the hop
        // breaker for that fixture — so validation refuses it up front.
        let base = || FixtureSpec {
            id: "ok-fixture".to_string(),
            schedule: Some(ScheduleSpec::DailyAt(9, 0, None)),
            trigger: None,
            toolbelt: vec![],
            template: "hello".to_string(),
            budget: BudgetCap::default(),
            output_contract: None,
        };
        let mut spec = base();
        spec.id = "aa-".repeat(21) + "a"; // exactly 64 chars, kebab-case
        assert_eq!(spec.id.len(), MAX_ID_LEN);
        assert!(validate_fixture(&spec).is_ok());

        spec.id.push('a'); // 65 chars: still kebab, now over the cap
        assert_eq!(spec.id.len(), MAX_ID_LEN + 1);
        assert!(validate_fixture(&spec).is_err());
    }

    // ---------- tz-aware daily_at (issue #192) ----------

    #[test]
    fn parses_daily_at_with_iana_tz() {
        let spec: ScheduleSpec =
            serde_json::from_str(r#"{"daily_at":"08:30","tz":"Europe/Istanbul"}"#).unwrap();
        assert_eq!(
            spec,
            ScheduleSpec::DailyAt(8, 30, Some(chrono_tz::Tz::Europe__Istanbul))
        );
    }

    #[test]
    fn rejects_unknown_tz_name() {
        assert!(serde_json::from_str::<ScheduleSpec>(
            r#"{"daily_at":"08:30","tz":"Mars/Olympus"}"#
        )
        .is_err());
        assert!(serde_json::from_str::<ScheduleSpec>(r#"{"daily_at":"08:30","tz":""}"#).is_err());
    }

    #[test]
    fn tz_free_daily_at_serializes_without_a_tz_key() {
        // Back-compat wire shape: no tz round-trips to exactly the old form.
        let json = serde_json::to_string(&ScheduleSpec::DailyAt(9, 5, None)).unwrap();
        assert_eq!(json, r#"{"daily_at":"09:05"}"#);
        let tz_json = serde_json::to_string(&ScheduleSpec::DailyAt(
            8,
            30,
            Some(chrono_tz::Tz::Europe__Istanbul),
        ))
        .unwrap();
        assert_eq!(tz_json, r#"{"daily_at":"08:30","tz":"Europe/Istanbul"}"#);
    }

    #[test]
    fn tz_aware_daily_at_resolves_wall_time_to_utc() {
        // The issue's exact scenario: "08:30" in permanent +03 must fire at
        // 05:30 UTC, not be written as a lying 08:30 UTC.
        let sched = ScheduleSpec::DailyAt(8, 30, Some(chrono_tz::Tz::Europe__Istanbul));
        // 04:00 UTC = 07:00 +03 → today's 08:30 +03 (= 05:30 UTC) is future.
        assert_eq!(
            next_due(&sched, utc(2026, 10, 15, 4, 0, 0)),
            utc(2026, 10, 15, 5, 30, 0)
        );
        // 06:00 UTC = 09:00 +03 → past today's slot, rolls to tomorrow.
        assert_eq!(
            next_due(&sched, utc(2026, 10, 15, 6, 0, 0)),
            utc(2026, 10, 16, 5, 30, 0)
        );
    }

    #[test]
    fn dst_gap_fires_at_the_end_of_the_gap() {
        // America/New_York springs forward 2026-03-08 at 02:00 local; wall
        // 02:30 does not exist. Convention: project with the offset in force
        // one day earlier (EST, -05:00) → 07:30 UTC = 03:30 EDT, the first
        // instant after the gap.
        let sched = ScheduleSpec::DailyAt(2, 30, Some(chrono_tz::Tz::America__New_York));
        assert_eq!(
            next_due(&sched, utc(2026, 3, 8, 5, 0, 0)),
            utc(2026, 3, 8, 7, 30, 0)
        );
    }

    #[test]
    fn dst_ambiguous_wall_time_takes_the_earlier_occurrence() {
        // America/New_York falls back 2026-11-01: local 01:30 happens twice
        // (01:30 EDT = 05:30 UTC, then 01:30 EST = 06:30 UTC). The earliest
        // occurrence wins so the fixture fires once, deterministically.
        let sched = ScheduleSpec::DailyAt(1, 30, Some(chrono_tz::Tz::America__New_York));
        assert_eq!(
            next_due(&sched, utc(2026, 10, 31, 12, 0, 0)),
            utc(2026, 11, 1, 5, 30, 0)
        );
    }
}

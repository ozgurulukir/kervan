//! Event-driven wake-ups — spawn fresh agent sessions from daemon events.
//!
//! Subscriptions are stored in ~/.kervan/wake.json and persist across
//! daemon restarts. When a matching daemon event fires (team completion,
//! background task completion, catalog artifact creation, cron job finish,
//! inbound webhook), the manager spawns a fresh query session carrying the
//! subscription prompt plus the event payload as context — the same fresh
//! session mechanism the cron scheduler uses — and broadcasts the result to
//! all connected clients.
//!
//! Guardrails keep chatty event sources from turning into wake storms:
//! per-subscription rate limit, dedup window, optional quiet hours, a
//! daemon-wide cap on concurrent wakes, and a bounded wake history that is
//! visible through the status surface.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex, Semaphore};

use crate::fs_atomic::write_atomic_async;
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};

const WAKE_FILE: &str = "wake.json";
/// `AgentTeam.metadata` / `BackgroundTask` key carrying an `on_completion`
/// hook through to the terminal-status publisher.
pub const WAKE_COMPLETION_HOOK_KEY: &str = "wake_completion_hook";
/// Shared cap on model-generated outcome text in wake payloads and inline
/// follow-up prompts.
pub const FOLLOWUP_SNIPPET_CHARS: usize = 2_000;
/// These fallbacks mirror the `WakeConfig` serde defaults. The no-config
/// construction path must not diverge from the operator-facing knobs.
const DEFAULT_MAX_CONCURRENT: usize = crate::config::default_wake_max_concurrent();
const DEFAULT_MAX_PAYLOAD_CHARS: usize = crate::config::default_wake_max_payload_chars();
const DEFAULT_HISTORY_LIMIT: usize = crate::config::default_wake_history_limit();
/// Wake result text stored in history per entry. `pub(crate)` so the
/// tool-prompt teaching (#1101) and its ratchet test (#1103) cite the
/// same constant instead of a copy that can go stale.
pub(crate) const HISTORY_RESULT_SNIPPET_CHARS: usize = 500;

/// Closure that spawns a fresh query session for a prompt, returning a
/// handle to its final text. Installed once the daemon's tool registry
/// exists; the shape mirrors the cron scheduler's runner.
pub type WakeRunner =
    Arc<dyn Fn(String, Option<String>) -> tokio::task::JoinHandle<String> + Send + Sync>;

// ── Data structures ──

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WakeSubscription {
    pub id: String,
    pub name: String,
    /// Comma-separated event patterns: exact kind ("team.completed"), prefix
    /// wildcard ("task.*"), or "*" for every event.
    pub event_pattern: String,
    pub prompt: String,
    /// Which project cwd to run the wake session in (None = $HOME).
    pub cwd: Option<String>,
    pub enabled: bool,
    pub created_at: String,
    /// Minimum seconds between two fires of this subscription (rate limit).
    /// 0 = no rate limit.
    pub min_interval_secs: u64,
    /// Skip re-firing while the same event summary recurs within this many
    /// seconds. None = dedup disabled.
    pub dedup_window_secs: Option<u64>,
    /// "HH:MM-HH:MM" window (UTC) during which events are skipped; may span
    /// midnight (e.g. "23:00-07:00").
    pub quiet_hours: Option<String>,
    pub last_fired: Option<String>,
    pub last_result: Option<String>,
}

/// A daemon event that may wake a subscription.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WakeEvent {
    /// Event kind, e.g. "team.completed", "task.completed",
    /// "artifact.created", "cron.job_finished", "webhook".
    pub kind: String,
    /// Human-readable origin (team id, task description, project name, ...).
    pub source: String,
    /// One-line summary used for dedup and prompt context.
    pub summary: String,
    /// Structured payload injected into the wake prompt.
    pub payload: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WakeResult {
    pub subscription_id: String,
    pub subscription_name: String,
    pub event_kind: String,
    pub text: String,
    pub timestamp: String,
}

/// Whether a matched subscription fired or was skipped (and why).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeAction {
    Fired,
    Skipped,
}

/// One wake-system history row.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WakeHistoryEntry {
    pub id: String,
    pub timestamp: String,
    /// Subscription name, or "inline:<label>" for direct completion callbacks.
    pub subscription: String,
    pub event_kind: String,
    pub action: WakeAction,
    /// Skip reason or a fire-time note.
    pub detail: Option<String>,
    /// Final session text, filled in when the spawned run completes.
    pub result: Option<String>,
}

/// Snapshot returned by the status surface.
#[derive(Clone, Debug, Serialize)]
pub struct WakeStatus {
    pub subscriptions: Vec<WakeSubscription>,
    pub history: Vec<WakeHistoryEntry>,
    /// Lifetime fired-wake count (the history log alone is capped).
    pub fired_total: usize,
    /// Lifetime skipped-event count.
    pub skipped_total: usize,
    /// Free slots under the daemon-wide concurrent-wake cap.
    pub wake_slots_available: usize,
}

// ── Pattern & guard helpers ──

/// Shared completion-hook semantics (TaskTool `on_completion` and the
/// TeamTool equivalent): a hook text that exactly names an existing
/// subscription triggers ONLY that subscription (no double-fire through the
/// pattern path); any other text runs as an inline follow-up session with
/// the caller-supplied prompt (already seeded with the outcome) and cwd.
pub async fn dispatch_completion_hook(
    wake: &Arc<WakeManager>,
    event: WakeEvent,
    hook: &str,
    follow_up_prompt: String,
    label: String,
    cwd: Option<String>,
) {
    // Resolve by name here and trigger by id: `trigger` resolves ID-prefixes
    // first, so a hook text that prefixes some other subscription's id must
    // not fire the wrong subscription.
    let named = wake
        .list_subscriptions()
        .await
        .into_iter()
        .find(|s| s.name.eq_ignore_ascii_case(hook));
    if let Some(sub) = named {
        let _ = Arc::clone(wake).trigger(&sub.id, event).await;
        return;
    }
    if let Err(reason) = Arc::clone(wake)
        .fire_inline(label, follow_up_prompt, cwd)
        .await
    {
        // fire_inline already recorded the skip in the history.
        crate::log_lifecycle!(info, "Wake: inline completion hook not fired: {reason}");
    }
}

/// Match a comma-separated pattern list against an event kind. A pattern is
/// "*" (any), an exact kind ("team.completed"), or a prefix wildcard
/// ("task.*"). An empty pattern matches nothing.
pub fn pattern_matches(pattern: &str, kind: &str) -> bool {
    pattern
        .split(',')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .any(|p| {
            if p == "*" {
                true
            } else if let Some(prefix) = p.strip_suffix('*') {
                // Case-insensitive like exact patterns: "Task.*" must match
                // "task.completed".
                kind.to_ascii_lowercase()
                    .starts_with(&prefix.to_ascii_lowercase())
            } else {
                p.eq_ignore_ascii_case(kind)
            }
        })
}

/// Parse a "HH:MM-HH:MM" quiet-hours window and test a UTC time against it.
/// Windows may span midnight. Invalid windows fail open (never quiet).
pub fn in_quiet_hours(window: &str, now: &chrono::DateTime<chrono::Utc>) -> bool {
    use chrono::Timelike;
    let Some((start, end)) = window.split_once('-') else {
        return false;
    };
    let (Some(start_min), Some(end_min)) = (parse_hhmm(start), parse_hhmm(end)) else {
        return false;
    };
    let now_min = now.hour() * 60 + now.minute();
    if start_min <= end_min {
        now_min >= start_min && now_min < end_min
    } else {
        // Wraps midnight: "23:00-07:00" = [23:00, 24:00) ∪ [00:00, 07:00)
        now_min >= start_min || now_min < end_min
    }
}

fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

/// Seconds elapsed since an RFC 3339 timestamp (None when absent/unparsable).
fn secs_since(timestamp: &Option<String>, now: &chrono::DateTime<chrono::Utc>) -> Option<u64> {
    let ts = timestamp.as_deref()?;
    let parsed = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    let delta = now.signed_duration_since(parsed).num_seconds();
    Some(delta.max(0) as u64)
}

/// Truncate a string to at most `max` characters without splitting a char.
pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Validate an event-pattern list: every comma-separated token must be "*",
/// an exact kind, or a prefix wildcard, over kind-safe characters.
fn validate_event_pattern(pattern: &str) -> Result<(), String> {
    let tokens: Vec<&str> = pattern.split(',').map(|p| p.trim()).collect();
    if tokens.iter().all(|t| t.is_empty()) {
        return Err("event_pattern must not be empty".to_string());
    }
    for token in tokens.into_iter().filter(|t| !t.is_empty()) {
        let ok = token == "*"
            || token
                .strip_suffix('*')
                .map(kind_chars_ok)
                .unwrap_or_else(|| kind_chars_ok(token));
        if !ok {
            return Err(format!(
                "Invalid event pattern '{}'. Use exact kinds (\"team.completed\"), \
                 prefix wildcards (\"task.*\"), or \"*\", comma-separated",
                token
            ));
        }
    }
    Ok(())
}

fn kind_chars_ok(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

// ── Wake Manager ──

pub struct WakeManager {
    subscriptions: Mutex<Vec<WakeSubscription>>,
    /// Serializes persistence writes across concurrent wake add/remove/toggle/stamp operations (#513).
    persist_lock: Mutex<()>,
    config_path: PathBuf,
    /// Broadcast channel for wake results → all clients.
    result_tx: broadcast::Sender<WakeResult>,
    /// In-memory wake history (oldest first, capped).
    history: Mutex<VecDeque<WakeHistoryEntry>>,
    /// Per-subscription dedup state: id → (unix secs, summary hash).
    dedup_state: Mutex<HashMap<String, (u64, u64)>>,
    /// Daemon-wide cap on concurrently running wake sessions.
    wake_slots: Arc<Semaphore>,
    /// Session spawner, installed once the daemon tool registry exists.
    runner: std::sync::Mutex<Option<WakeRunner>>,
    /// Lifetime counters — the history log is capped, these are not.
    fired_total: AtomicUsize,
    skipped_total: AtomicUsize,
    max_payload_chars: usize,
    history_limit: usize,
    /// Rate limit inherited by subscriptions added without an explicit one.
    default_min_interval_secs: u64,
}

impl Default for WakeManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Default persisted-subscription location: `$KERVAN_HOME/wake.json`, else
/// `<user home>/.kervan/wake.json`; the empty sentinel when no root (#669).
pub fn default_wake_path() -> PathBuf {
    crate::brand::state_path(WAKE_FILE)
}

impl WakeManager {
    pub fn new() -> Self {
        Self::new_with_path(default_wake_path())
    }

    /// Construct a `WakeManager` with a custom configuration path (hermetic
    /// test seam) and default guardrail limits.
    pub fn new_with_path(config_path: PathBuf) -> Self {
        Self::with_options(
            config_path,
            DEFAULT_MAX_CONCURRENT,
            DEFAULT_MAX_PAYLOAD_CHARS,
            DEFAULT_HISTORY_LIMIT,
            0,
        )
    }

    /// Construct with explicit guardrail limits (from the `wake` config
    /// section): concurrent-wake cap, prompt payload truncation, history cap,
    /// and the rate limit inherited by subscriptions without their own.
    pub fn with_options(
        config_path: PathBuf,
        max_concurrent: usize,
        max_payload_chars: usize,
        history_limit: usize,
        default_min_interval_secs: u64,
    ) -> Self {
        let subscriptions = Self::load_subscriptions(&config_path);
        let (result_tx, _) = broadcast::channel(64);
        Self {
            subscriptions: Mutex::new(subscriptions),
            persist_lock: Mutex::new(()),
            config_path,
            result_tx,
            history: Mutex::new(VecDeque::new()),
            dedup_state: Mutex::new(HashMap::new()),
            wake_slots: Arc::new(Semaphore::new(max_concurrent.max(1))),
            runner: std::sync::Mutex::new(None),
            fired_total: AtomicUsize::new(0),
            skipped_total: AtomicUsize::new(0),
            max_payload_chars: max_payload_chars.max(256),
            history_limit: history_limit.max(1),
            default_min_interval_secs,
        }
    }

    /// Subscribe to wake results (for clients to receive notifications).
    pub fn subscribe(&self) -> broadcast::Receiver<WakeResult> {
        self.result_tx.subscribe()
    }

    /// Install the session spawner. Events published before this falls
    /// through to a "no runner" skip so the history shows what was dropped.
    pub fn set_runner(&self, runner: WakeRunner) {
        if let Ok(mut slot) = self.runner.lock() {
            *slot = Some(runner);
        }
    }

    fn current_runner(&self) -> Option<WakeRunner> {
        self.runner.lock().ok().and_then(|slot| slot.clone())
    }

    /// Path of the persisted subscription file (exposed for diagnostics).
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Add a wake subscription. `min_interval_secs: None` inherits the
    /// daemon default rate limit; explicit 0 disables the rate limit.
    #[allow(clippy::too_many_arguments)]
    pub async fn add_subscription(
        &self,
        name: String,
        event_pattern: String,
        prompt: String,
        cwd: Option<String>,
        min_interval_secs: Option<u64>,
        dedup_window_secs: Option<u64>,
        quiet_hours: Option<String>,
    ) -> Result<WakeSubscription, String> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err("Subscription name must not be empty".to_string());
        }
        validate_event_pattern(&event_pattern)?;
        if prompt.trim().is_empty() {
            return Err("Prompt must not be empty".to_string());
        }
        if let Some(ref window) = quiet_hours {
            // start == end would silently define an empty window; reject it
            // as the likely user error it is.
            let valid = match window.split_once('-') {
                Some((start, end)) => {
                    start.trim() != end.trim() && in_quiet_hours_is_parseable(window)
                }
                None => false,
            };
            if !valid {
                return Err(format!(
                    "Invalid quiet hours '{}'. Expected HH:MM-HH:MM (UTC), e.g. 23:00-07:00",
                    window
                ));
            }
        }

        let _persist = self.persist_lock.lock().await;
        let subscriptions = self.subscriptions.lock().await;
        if subscriptions
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&name))
        {
            return Err(format!(
                "A wake subscription named '{}' already exists — names must be unique \
                 because completion hooks resolve by name",
                name
            ));
        }

        let sub = WakeSubscription {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            name,
            event_pattern: event_pattern.trim().to_string(),
            prompt,
            cwd,
            enabled: true,
            created_at: chrono::Utc::now().to_rfc3339(),
            min_interval_secs: min_interval_secs.unwrap_or(self.default_min_interval_secs),
            dedup_window_secs,
            quiet_hours,
            last_fired: None,
            last_result: None,
        };

        // Persist before the in-memory insert so a failed save leaves the
        // manager untouched; the lock is dropped across the disk write.
        let mut persisted = subscriptions.clone();
        persisted.push(sub.clone());
        drop(subscriptions);
        self.save_subscriptions_async(&persisted).await?;
        self.subscriptions.lock().await.push(sub.clone());
        Ok(sub)
    }

    /// Remove a subscription by ID.
    pub async fn remove_subscription(&self, id: &str) -> bool {
        let _persist = self.persist_lock.lock().await;
        let (removed, snapshot) = {
            let mut subscriptions = self.subscriptions.lock().await;
            let before = subscriptions.len();
            subscriptions.retain(|s| s.id != id);
            (subscriptions.len() < before, subscriptions.clone())
        };
        if removed {
            // Dead dedup state keyed by a removed id would never be consulted
            // again; drop it so the map stays bounded by live subscriptions.
            self.dedup_state.lock().await.remove(id);
            if let Err(error) = self.save_subscriptions_async(&snapshot).await {
                crate::log_lifecycle!(
                    warn,
                    "Wake: failed to persist removed subscription: {error}"
                );
            }
        }
        removed
    }

    /// Enable/disable a subscription.
    pub async fn toggle_subscription(&self, id: &str) -> Option<bool> {
        let _persist = self.persist_lock.lock().await;
        let (result, snapshot) = {
            let mut subscriptions = self.subscriptions.lock().await;
            let mut result = None;
            for sub in subscriptions.iter_mut() {
                if sub.id == id {
                    sub.enabled = !sub.enabled;
                    result = Some(sub.enabled);
                    break;
                }
            }
            (result, subscriptions.clone())
        };
        if result.is_some() {
            if let Err(error) = self.save_subscriptions_async(&snapshot).await {
                crate::log_lifecycle!(
                    warn,
                    "Wake: failed to persist toggled subscription: {error}"
                );
            }
        }
        result
    }

    /// List all subscriptions.
    pub async fn list_subscriptions(&self) -> Vec<WakeSubscription> {
        self.subscriptions.lock().await.clone()
    }

    /// Resolve a subscription by exact/case-insensitive/prefix ID or unique
    /// name — the same resolution surface completion hooks use.
    pub async fn resolve_subscription(&self, query: &str) -> Result<WakeSubscription, String> {
        let clean = query.trim().trim_start_matches('#');
        let subscriptions = self.subscriptions.lock().await.clone();

        if let Some(s) = subscriptions.iter().find(|s| s.id == clean) {
            return Ok(s.clone());
        }
        if let Some(s) = subscriptions
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(clean))
        {
            return Ok(s.clone());
        }
        if clean.len() >= 4 {
            let prefix: Vec<_> = subscriptions
                .iter()
                .filter(|s| {
                    s.id.to_ascii_lowercase()
                        .starts_with(&clean.to_ascii_lowercase())
                })
                .collect();
            if prefix.len() == 1 {
                return Ok(prefix[0].clone());
            }
            if prefix.len() > 1 {
                return Err(format!(
                    "Ambiguous subscription ID prefix '{}' matches multiple subscriptions: {}",
                    clean,
                    prefix
                        .iter()
                        .map(|s| s.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        let by_name: Vec<_> = subscriptions
            .iter()
            .filter(|s| s.name.eq_ignore_ascii_case(clean))
            .collect();
        if by_name.len() == 1 {
            return Ok(by_name[0].clone());
        }
        if by_name.len() > 1 {
            return Err(format!(
                "Ambiguous subscription name '{}' matches multiple subscriptions",
                query
            ));
        }
        Err(format!(
            "No wake subscription found for '{}'. Use WakeTool(operation: 'list') to view subscriptions.",
            query
        ))
    }

    /// Publish an event to every enabled subscription whose pattern matches.
    /// Non-matching subscriptions are untouched; guard rejections land in
    /// the history so rate-limit skips stay visible.
    pub async fn publish(self: Arc<Self>, event: WakeEvent) {
        if event.kind.is_empty() {
            return;
        }
        let subscriptions = self.subscriptions.lock().await.clone();
        for sub in subscriptions {
            if !sub.enabled {
                continue;
            }
            if !pattern_matches(&sub.event_pattern, &event.kind) {
                continue;
            }
            if let Err(reason) = Arc::clone(&self).try_fire(&sub, &event).await {
                self.record_skip(&sub.name, &event.kind, &reason).await;
            }
        }
    }

    /// Force-fire one subscription by ID or name regardless of its pattern —
    /// the webhook entry point and completion-hook "subscription name" mode.
    pub async fn trigger(self: Arc<Self>, target: &str, event: WakeEvent) -> Result<(), String> {
        let sub = match self.resolve_subscription(target).await {
            Ok(sub) => sub,
            Err(reason) => {
                self.record_skip(target, &event.kind, &reason).await;
                return Err(reason);
            }
        };
        match Arc::clone(&self).try_fire(&sub, &event).await {
            Ok(()) => Ok(()),
            Err(reason) => {
                self.record_skip(&sub.name, &event.kind, &reason).await;
                Err(format!("Wake '{}' not fired: {}", sub.name, reason))
            }
        }
    }

    /// Spawn a follow-up session directly (completion-hook inline mode) —
    /// no subscription required, still capped by the concurrent-wake limit
    /// and recorded in the history. Rejections are recorded as skips so a
    /// dropped callback is never silent.
    pub async fn fire_inline(
        self: Arc<Self>,
        label: String,
        prompt: String,
        cwd: Option<String>,
    ) -> Result<(), String> {
        let inline_name = format!("inline:{label}");
        let Some(runner) = self.current_runner() else {
            let reason = "wake runner not installed".to_string();
            self.record_skip(&inline_name, "callback", &reason).await;
            return Err(reason);
        };
        let permit = match self.wake_slots.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                let reason = "max concurrent wakes busy".to_string();
                self.record_skip(&inline_name, "callback", &reason).await;
                return Err(reason);
            }
        };

        let entry = self
            .push_history(WakeHistoryEntry {
                id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                subscription: format!("inline:{label}"),
                event_kind: "callback".to_string(),
                action: WakeAction::Fired,
                detail: None,
                result: None,
            })
            .await;

        let handle = runner(prompt, cwd);
        emit_global(
            FeedEvent::new(EventKind::SessionWake)
                .correlation_id(entry.clone())
                .reason("inline"),
        );
        let manager = Arc::clone(&self);
        tokio::spawn(async move {
            let text = handle
                .await
                .unwrap_or_else(|e| format!("Wake session error: {}", e));
            let _ignore = permit;
            manager.complete_history(&entry, &text).await;
            emit_global(FeedEvent::new(EventKind::SessionEnd).correlation_id(entry.clone()));
            let _ = manager.result_tx.send(WakeResult {
                subscription_id: String::new(),
                subscription_name: format!("inline:{label}"),
                event_kind: "callback".to_string(),
                text,
                timestamp: chrono::Utc::now().to_rfc3339(),
            });
        });
        Ok(())
    }

    /// Lock-free fired/skipped counters for the health probe (#1105):
    /// two atomic loads, no subscription/history clone.
    pub fn fired_skipped_totals(&self) -> (usize, usize) {
        (
            self.fired_total.load(Ordering::Relaxed),
            self.skipped_total.load(Ordering::Relaxed),
        )
    }

    /// Status snapshot for the scheduler surface.
    pub async fn status(&self) -> WakeStatus {
        let subscriptions = self.subscriptions.lock().await.clone();
        let history = self.history.lock().await.clone();
        WakeStatus {
            fired_total: self.fired_total.load(Ordering::Relaxed),
            skipped_total: self.skipped_total.load(Ordering::Relaxed),
            wake_slots_available: self.wake_slots.available_permits(),
            subscriptions,
            history: history.into_iter().collect(),
        }
    }

    // ── Fire path ──

    /// Apply the guardrail stack and spawn the wake session. `Ok` means a
    /// session was spawned; `Err` carries the skip reason. Rejections before
    /// the rate-limit stamp (quiet hours, missing runner, concurrency cap)
    /// consume neither the rate-limit window nor a dedup slot; a
    /// dedup-blocked event may refresh the stamp, which only delays — never
    /// drops — the next distinct fire.
    async fn try_fire(
        self: Arc<Self>,
        sub: &WakeSubscription,
        event: &WakeEvent,
    ) -> Result<(), String> {
        if !sub.enabled {
            return Err("subscription is disabled".to_string());
        }
        let now = chrono::Utc::now();
        if let Some(ref window) = sub.quiet_hours {
            if in_quiet_hours(window, &now) {
                return Err(format!("quiet hours ({window})"));
            }
        }
        let Some(runner) = self.current_runner() else {
            return Err("wake runner not installed".to_string());
        };
        let permit = self
            .wake_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| "max concurrent wakes busy".to_string())?;

        // Rate-limit check and stamp share one lock acquisition so two
        // concurrent events cannot both pass the window.
        self.check_and_stamp_fired(&sub.id, sub.min_interval_secs, &now)
            .await?;
        if let Some(window_secs) = sub.dedup_window_secs {
            if self.dedup_hit(&sub.id, event, window_secs, &now).await {
                return Err(format!(
                    "duplicate summary within {}s dedup window",
                    window_secs
                ));
            }
        }

        self.fired_total.fetch_add(1, Ordering::Relaxed);
        let prompt = build_wake_prompt(&sub.prompt, event, self.max_payload_chars);
        let handle = runner(prompt, sub.cwd.clone());

        let entry = self
            .push_history(WakeHistoryEntry {
                id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                subscription: sub.name.clone(),
                event_kind: event.kind.clone(),
                action: WakeAction::Fired,
                detail: Some(format!(
                    "{} from {}: {}",
                    event.kind, event.source, event.summary
                )),
                result: None,
            })
            .await;

        emit_global(
            FeedEvent::new(EventKind::SessionWake)
                .correlation_id(entry.clone())
                .reason("scheduled"),
        );
        let manager = Arc::clone(&self);
        let sub_id = sub.id.clone();
        let sub_name = sub.name.clone();
        let event_kind = event.kind.clone();
        tokio::spawn(async move {
            let text = handle
                .await
                .unwrap_or_else(|e| format!("Wake session error: {}", e));
            let _ignore = permit;
            manager.complete_history(&entry, &text).await;
            emit_global(FeedEvent::new(EventKind::SessionEnd).correlation_id(entry.clone()));
            manager.stamp_result(&sub_id, &text).await;
            let _ = manager.result_tx.send(WakeResult {
                subscription_id: sub_id,
                subscription_name: sub_name,
                event_kind,
                text,
                timestamp: chrono::Utc::now().to_rfc3339(),
            });
        });
        Ok(())
    }

    /// True when the same summary already fired within the dedup window.
    async fn dedup_hit(
        &self,
        sub_id: &str,
        event: &WakeEvent,
        window_secs: u64,
        now: &chrono::DateTime<chrono::Utc>,
    ) -> bool {
        let hash = summary_hash(&event.summary);
        let mut dedup = self.dedup_state.lock().await;
        if let Some(&(ts, prev_hash)) = dedup.get(sub_id) {
            let elapsed = now.timestamp().saturating_sub(ts as i64) as u64;
            if elapsed < window_secs && prev_hash == hash {
                return true;
            }
        }
        dedup.insert(sub_id.to_string(), (now.timestamp().max(0) as u64, hash));
        false
    }

    /// Atomically rate-limit-check and stamp `last_fired`: check and stamp
    /// share one lock acquisition so two concurrent events cannot both pass
    /// the window. The disk write happens after the guard drops.
    async fn check_and_stamp_fired(
        &self,
        sub_id: &str,
        min_interval_secs: u64,
        now: &chrono::DateTime<chrono::Utc>,
    ) -> Result<(), String> {
        let _persist = self.persist_lock.lock().await;
        let snapshot = {
            let mut subscriptions = self.subscriptions.lock().await;
            let Some(sub) = subscriptions.iter_mut().find(|s| s.id == sub_id) else {
                return Err("subscription was removed".to_string());
            };
            if min_interval_secs > 0 {
                if let Some(secs) = secs_since(&sub.last_fired, now) {
                    if secs < min_interval_secs {
                        return Err(format!(
                            "rate limited (fired {secs}s ago, min interval {min_interval_secs}s)"
                        ));
                    }
                }
            }
            sub.last_fired = Some(now.to_rfc3339());
            subscriptions.clone()
        };
        if let Err(error) = self.save_subscriptions_async(&snapshot).await {
            crate::log_lifecycle!(warn, "Wake: failed to persist fire timestamp: {error}");
        }
        Ok(())
    }

    async fn stamp_result(&self, sub_id: &str, text: &str) {
        let _persist = self.persist_lock.lock().await;
        let snapshot = {
            let mut subscriptions = self.subscriptions.lock().await;
            for sub in subscriptions.iter_mut() {
                if sub.id == sub_id {
                    sub.last_result = Some(truncate_chars(text, HISTORY_RESULT_SNIPPET_CHARS));
                    break;
                }
            }
            subscriptions.clone()
        };
        if let Err(error) = self.save_subscriptions_async(&snapshot).await {
            crate::log_lifecycle!(warn, "Wake: failed to persist result: {error}");
        }
    }

    async fn record_skip(&self, subscription: &str, event_kind: &str, reason: &str) {
        self.skipped_total.fetch_add(1, Ordering::Relaxed);
        let entry_id = self
            .push_history(WakeHistoryEntry {
                id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                subscription: subscription.to_string(),
                event_kind: event_kind.to_string(),
                action: WakeAction::Skipped,
                detail: Some(reason.to_string()),
                result: None,
            })
            .await;
        // Feed record for every guard skip (#1104): this is the single
        // choke point all five skip call sites funnel through, so one
        // emit here makes governance refusals timeline-visible.
        emit_global(
            FeedEvent::new(EventKind::WakeSkipped)
                .agent(subscription.to_string())
                .correlation_id(entry_id)
                .reason(reason.to_string())
                .extra("event_kind", serde_json::json!(event_kind)),
        );
    }

    /// Append to the capped history log and return the entry id.
    async fn push_history(&self, entry: WakeHistoryEntry) -> String {
        let id = entry.id.clone();
        let mut history = self.history.lock().await;
        while history.len() >= self.history_limit {
            history.pop_front();
        }
        history.push_back(entry);
        id
    }

    /// Attach the final session text to a history entry.
    async fn complete_history(&self, entry_id: &str, text: &str) {
        let mut history = self.history.lock().await;
        for entry in history.iter_mut() {
            if entry.id == entry_id {
                entry.result = Some(truncate_chars(text, HISTORY_RESULT_SNIPPET_CHARS));
                break;
            }
        }
    }

    // ── Persistence ──
    // (Fire-path methods take `self: Arc<Self>` so the spawned completion
    // watchers can hold the manager.)

    fn load_subscriptions(path: &Path) -> Vec<WakeSubscription> {
        match std::fs::read_to_string(path) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_else(|error| {
                crate::log_lifecycle!(
                    warn,
                    "Wake: cannot load {} because the state is malformed: {}. No subscriptions loaded.",
                    path.display(),
                    error
                );
                Vec::new()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                crate::log_lifecycle!(
                    warn,
                    "Wake: cannot load {} because the state file could not be read: {}. No subscriptions loaded.",
                    path.display(),
                    error
                );
                Vec::new()
            }
        }
    }

    /// Persist subscriptions: atomic async write (the subscriptions lock
    /// must NOT be held across this), then the file is locked down to the
    /// owner — subscription prompts and result snippets are session-derived
    /// content.
    async fn save_subscriptions_async(
        &self,
        subscriptions: &[WakeSubscription],
    ) -> Result<(), String> {
        let json = serde_json::to_string_pretty(subscriptions).map_err(|error| {
            format!("Cannot save wake subscriptions because serialization failed: {error}")
        })?;
        write_atomic_async(self.config_path.clone(), json.into_bytes())
            .await
            .map_err(|error| {
                format!(
                    "Cannot save wake subscriptions because the state file could not be written: {error}"
                )
            })?;
        let _ = crate::platform::perms::secure_file(&self.config_path);
        Ok(())
    }

    /// Re-persist the current subscriptions under the sequencing lock so a
    /// shutdown racing a mutation cannot leave a stale snapshot on disk
    /// (#573 finding 4).
    pub async fn flush(&self) {
        let _persist = self.persist_lock.lock().await;
        let subscriptions = self.subscriptions.lock().await.clone();
        if let Err(error) = self.save_subscriptions_async(&subscriptions).await {
            crate::log_lifecycle!(warn, "[wake] flush failed: {error}");
        }
    }
}

fn in_quiet_hours_is_parseable(window: &str) -> bool {
    let Some((start, end)) = window.split_once('-') else {
        return false;
    };
    matches!((parse_hhmm(start), parse_hhmm(end)), (Some(_), Some(_)))
}

fn summary_hash(summary: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    summary.hash(&mut hasher);
    hasher.finish()
}

/// Compose the session prompt: subscription instructions plus the event
/// payload as context, truncated so one huge event cannot blow the window.
fn build_wake_prompt(prompt: &str, event: &WakeEvent, max_payload_chars: usize) -> String {
    let payload = serde_json::to_string_pretty(&event.payload).unwrap_or_default();
    format!(
        "{}\n\n---\nWake trigger: {} event from {}\nSummary: {}\n\nEvent payload:\n{}",
        prompt,
        event.kind,
        event.source,
        event.summary,
        truncate_chars(&payload, max_payload_chars)
    )
}

#[cfg(test)]
#[path = "wake_tests.rs"]
mod tests;

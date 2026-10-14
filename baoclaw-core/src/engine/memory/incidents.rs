//! Episodic incident synthesis and staleness flap dampening.
//!
//! Records architectural breakages, upstream dependency invalidations, and
//! task verification failures into episodic memory cases.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};

/// Severity of an episodic breakage incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IncidentSeverity {
    Warning,
    Error,
    Critical,
}

impl std::fmt::Display for IncidentSeverity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Warning => write!(f, "warning"),
            Self::Error => write!(f, "error"),
            Self::Critical => write!(f, "critical"),
        }
    }
}

/// Legacy plan alias for [`EpisodicIncident`].
pub type BuildFailureIncident = EpisodicIncident;

/// Structured episodic incident model capturing breakage cause and effect.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EpisodicIncident {
    pub id: String,
    pub title: String,
    pub severity: IncidentSeverity,
    pub trigger_urn: String,
    pub affected_urn: Option<String>,
    pub causal_path: Option<String>,
    pub symptom: String,
    pub mitigation: Option<String>,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_details: Option<String>,
}

impl EpisodicIncident {
    /// Deterministic deduplication key for flap filtering and memory upsert.
    pub fn dedup_key(&self) -> String {
        let affected = self.affected_urn.as_deref().unwrap_or("none");
        let mut h: u64 = 0xcbf29ce484222325;
        for b in self.symptom.as_bytes() {
            h = (h ^ (*b as u64)).wrapping_mul(0x100000001b3);
        }
        format!("{}:{}:{:016x}", self.trigger_urn, affected, h)
    }

    /// Render narrative markdown representation for [`crate::engine::memory::MemoryStore`].
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        if let Some(ref affected) = self.affected_urn {
            if affected.starts_with("task:") {
                out.push_str(&format!(
                    "[INCIDENT] Task '{}' failed against stale dependencies.\n",
                    self.title
                ));
                out.push_str(&format!("- Trigger / Stale URN: {}\n", self.trigger_urn));
            } else {
                out.push_str(&format!(
                    "[STALENESS-CASE] Upstream '{}' invalidated downstream '{}'.\n",
                    self.trigger_urn, affected
                ));
            }
        } else {
            out.push_str(&format!(
                "[INCIDENT] Task '{}' failed against stale dependencies.\n",
                self.title
            ));
            out.push_str(&format!("- Trigger / Stale URN: {}\n", self.trigger_urn));
        }
        out.push_str(&format!("- Severity: {}\n", self.severity));
        if let Some(ref path) = self.causal_path {
            out.push_str(&format!("- Causal Path: {}\n", path));
        }
        out.push_str(&format!("- Symptom: {}\n", self.symptom));
        if let Some(ref mit) = self.mitigation {
            out.push_str(&format!("- Mitigation: {}\n", mit));
        }
        if let Some(ref raw) = self.raw_details {
            let bounded = if raw.chars().count() > 400 {
                let s: String = raw.chars().take(400).collect();
                format!("{}...", s)
            } else {
                raw.clone()
            };
            out.push_str(&format!("- Details: {}\n", bounded));
        }
        out.trim_end().to_string()
    }
}

/// In-memory flap dampener caching recent incident keys with a cooldown duration.
pub struct IncidentFlapFilter {
    cooldown: Duration,
    recent: Mutex<HashMap<String, Instant>>,
}

impl IncidentFlapFilter {
    /// Create a flap filter with the specified cooldown.
    pub fn new(cooldown: Duration) -> Self {
        Self {
            cooldown,
            recent: Mutex::new(HashMap::new()),
        }
    }

    /// Check if an incident should be recorded, updating the timestamp if allowed.
    pub fn should_record(&self, dedup_key: &str) -> bool {
        let mut map = self.recent.lock().unwrap();
        let now = Instant::now();

        // Evict expired entries older than 2x cooldown to bound memory
        let max_age = self.cooldown * 2;
        map.retain(|_, last_seen| now.duration_since(*last_seen) <= max_age);

        if let Some(last_seen) = map.get(dedup_key) {
            if now.duration_since(*last_seen) < self.cooldown {
                return false;
            }
        }

        map.insert(dedup_key.to_string(), now);
        true
    }
}

/// Generator and synthesizer for episodic incidents.
pub struct IncidentSynthesizer {
    filter: IncidentFlapFilter,
}

impl Default for IncidentSynthesizer {
    fn default() -> Self {
        Self::new(Duration::from_secs(300))
    }
}

impl IncidentSynthesizer {
    /// Create an incident synthesizer with a custom cooldown period.
    pub fn new(cooldown: Duration) -> Self {
        Self {
            filter: IncidentFlapFilter::new(cooldown),
        }
    }

    /// Synthesize an upstream invalidation incident if not dampened.
    pub fn synthesize_invalidation(
        &self,
        trigger_urn: &str,
        affected_urn: &str,
        causal_path: Option<&str>,
        reason: &str,
        severity: IncidentSeverity,
    ) -> Option<EpisodicIncident> {
        let incident = EpisodicIncident {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            title: format!("Staleness Invalidation: {}", affected_urn),
            severity,
            trigger_urn: trigger_urn.to_string(),
            affected_urn: Some(affected_urn.to_string()),
            causal_path: causal_path.map(|s| s.to_string()),
            symptom: reason.to_string(),
            mitigation: Some(format!(
                "Rebuild or revalidate '{}' following upstream change in '{}'",
                affected_urn, trigger_urn
            )),
            timestamp: Utc::now().to_rfc3339(),
            raw_details: None,
        };

        if self.filter.should_record(&incident.dedup_key()) {
            Some(incident)
        } else {
            None
        }
    }

    /// Synthesize a task verification failure against stale dependencies.
    pub fn synthesize_task_failure(
        &self,
        agent_id: &str,
        task_name: &str,
        stale_urns: &[String],
        error_message: &str,
    ) -> Option<EpisodicIncident> {
        let trigger = stale_urns.join(", ");
        let incident = EpisodicIncident {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            title: format!("{}: {}", agent_id, task_name),
            severity: IncidentSeverity::Error,
            trigger_urn: trigger.clone(),
            affected_urn: Some(format!("task:{}", agent_id)),
            causal_path: Some(format!("{} -> task:{}", trigger, agent_id)),
            symptom: error_message.to_string(),
            mitigation: Some(format!(
                "Re-run verification after rebuilding stale upstream dependencies: {}",
                trigger
            )),
            timestamp: Utc::now().to_rfc3339(),
            raw_details: Some(error_message.to_string()),
        };

        if self.filter.should_record(&incident.dedup_key()) {
            Some(incident)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_flap_filter_dampens_rapid_incidents() {
        let synth = IncidentSynthesizer::new(Duration::from_secs(60));
        let inc1 = synth.synthesize_invalidation(
            "urn:baoclaw:artifact:shared:types.d.ts",
            "urn:baoclaw:artifact:web:client.ts",
            Some("shared -> web"),
            "API breaking signature",
            IncidentSeverity::Error,
        );
        assert!(inc1.is_some());

        // Repeated invalidation within cooldown is filtered
        let inc2 = synth.synthesize_invalidation(
            "urn:baoclaw:artifact:shared:types.d.ts",
            "urn:baoclaw:artifact:web:client.ts",
            Some("shared -> web"),
            "API breaking signature",
            IncidentSeverity::Error,
        );
        assert!(inc2.is_none());
    }

    #[test]
    fn test_task_failure_synthesis() {
        let synth = IncidentSynthesizer::new(Duration::from_secs(60));
        let inc = synth.synthesize_task_failure(
            "agent-worker-1",
            "Build client bundle",
            &["urn:baoclaw:artifact:shared:types.d.ts".to_string()],
            "error TS2345: Argument of type 'string' is not assignable to 'number'",
        );
        assert!(inc.is_some());
        let incident = inc.unwrap();
        let md = incident.render_markdown();
        assert!(md.contains("[INCIDENT]"));
        assert!(md.contains("TS2345"));
        assert!(md.contains("Re-run verification after rebuilding"));
    }
}

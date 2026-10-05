use serde::{Deserialize, Serialize};

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::CatalogError;

/// Reference to an upstream dependency input with fingerprinting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputRef {
    pub urn: String,
    pub version: u64,
    pub content_hash: String,
}

/// Concurrency precondition required when appending events to a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Precondition {
    /// No concurrency check.
    Unconditional,
    /// Stream must not exist yet (no previous events).
    Absent,
    /// Stream must already exist with at least one event.
    Present,
    /// Stream's current version must exactly match the given number.
    AtVersion(i64),
}

/// Error returned when an append precondition is violated.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Precondition failed on stream '{stream_id}': expected {expected:?}, actual {actual:?}")]
pub struct PreconditionFailed {
    pub stream_id: String,
    pub expected: Precondition,
    pub actual: Option<i64>,
}

/// Precondition checking that a stream is at an expected version (or absent) before an append.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compare {
    pub stream_id: String,
    /// Expected stream version. `None` or `Some(0)` asserts that the stream has no events (is absent).
    pub expected_version: Option<i64>,
}

impl Compare {
    /// Asserts that the stream does not exist (has 0 events).
    pub fn absent(stream_id: impl Into<String>) -> Self {
        Self {
            stream_id: stream_id.into(),
            expected_version: None,
        }
    }

    /// Asserts that the stream is at the exact version given.
    /// If version <= 0, this is equivalent to absent.
    pub fn at_version(stream_id: impl Into<String>, version: i64) -> Self {
        Self {
            stream_id: stream_id.into(),
            expected_version: if version <= 0 { None } else { Some(version) },
        }
    }
}

/// An uncommitted event to be appended to a stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UncommittedEvent {
    pub event_type: String,
    pub schema_ver: i32,
    pub payload: String,
    pub causation_id: Option<String>,
    pub correlation_id: Option<String>,
}

/// An immutable event record as stored in SQLite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEventRecord {
    pub seq: i64,
    pub stream_id: String,
    pub version: i64,
    pub event_type: String,
    pub schema_ver: i32,
    pub payload: String,
    pub causation_id: Option<String>,
    pub correlation_id: Option<String>,
    pub recorded_at: String,
}

/// Filter criteria for watching or querying catalog events.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_types: Option<Vec<String>>,
}

impl WatchFilter {
    pub fn matches(&self, event: &CatalogEventRecord) -> bool {
        if let Some(ref prefix) = self.stream_prefix {
            if !event.stream_id.starts_with(prefix) {
                return false;
            }
        }
        if let Some(ref types) = self.event_types {
            if !types.is_empty() && !types.iter().any(|t| t == &event.event_type) {
                return false;
            }
        }
        true
    }
}

// ── Event Payloads ──────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryRecordedPayload {
    pub entry: IndexEntry,
    #[serde(default)]
    pub inputs: Vec<InputRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryRemovedPayload {
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryInvalidatedPayload {
    pub cause: String,
    #[serde(default)]
    pub upstream: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryRevalidatedPayload {
    #[serde(default)]
    pub verdict_basis: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliverableVersionRecordedPayload {
    pub urn: String,
    pub versioned_path: String,
    pub content_hash: String,
}

// ── Stream Validation ───────────────────────────────────────────────────────

/// Validates stream ID syntax according to SSOT:
/// Non-empty, no NUL character, length <= 512 bytes, no `..` path traversal segment.
pub fn validate_stream_id(stream_id: &str) -> Result<(), CatalogError> {
    if stream_id.is_empty() {
        return Err(CatalogError::Storage(
            "Stream ID cannot be empty".to_string(),
        ));
    }
    if stream_id.len() > 512 {
        return Err(CatalogError::Storage(format!(
            "Stream ID exceeds 512 bytes: len={}",
            stream_id.len()
        )));
    }
    if stream_id.contains('\0') || stream_id.chars().any(|c| c.is_control()) {
        return Err(CatalogError::Storage(
            "Stream ID cannot contain NUL or control characters".to_string(),
        ));
    }
    for segment in stream_id.split(['/', '\\']) {
        if segment == ".." {
            return Err(CatalogError::Storage(
                "Stream ID cannot contain '..' segments".to_string(),
            ));
        }
    }
    Ok(())
}

impl UncommittedEvent {
    pub fn entry_recorded(
        entry: IndexEntry,
        inputs: Vec<InputRef>,
        causation_id: Option<String>,
        correlation_id: Option<String>,
    ) -> Result<Self, CatalogError> {
        let payload = serde_json::to_string(&EntryRecordedPayload { entry, inputs })
            .map_err(|e| CatalogError::Serialization(e.to_string()))?;
        Ok(Self {
            event_type: "EntryRecorded".to_string(),
            schema_ver: 1,
            payload,
            causation_id,
            correlation_id,
        })
    }

    pub fn entry_removed(
        reason: Option<String>,
        causation_id: Option<String>,
        correlation_id: Option<String>,
    ) -> Result<Self, CatalogError> {
        let payload = serde_json::to_string(&EntryRemovedPayload { reason })
            .map_err(|e| CatalogError::Serialization(e.to_string()))?;
        Ok(Self {
            event_type: "EntryRemoved".to_string(),
            schema_ver: 1,
            payload,
            causation_id,
            correlation_id,
        })
    }

    pub fn entry_invalidated(
        cause: String,
        upstream: Option<String>,
        causation_id: Option<String>,
        correlation_id: Option<String>,
    ) -> Result<Self, CatalogError> {
        let payload = serde_json::to_string(&EntryInvalidatedPayload { cause, upstream })
            .map_err(|e| CatalogError::Serialization(e.to_string()))?;
        Ok(Self {
            event_type: "EntryInvalidated".to_string(),
            schema_ver: 1,
            payload,
            causation_id,
            correlation_id,
        })
    }

    pub fn entry_revalidated(
        verdict_basis: Option<String>,
        causation_id: Option<String>,
        correlation_id: Option<String>,
    ) -> Result<Self, CatalogError> {
        let payload = serde_json::to_string(&EntryRevalidatedPayload { verdict_basis })
            .map_err(|e| CatalogError::Serialization(e.to_string()))?;
        Ok(Self {
            event_type: "EntryRevalidated".to_string(),
            schema_ver: 1,
            payload,
            causation_id,
            correlation_id,
        })
    }

    pub fn deliverable_version_recorded(
        urn: String,
        versioned_path: String,
        content_hash: String,
        causation_id: Option<String>,
        correlation_id: Option<String>,
    ) -> Result<Self, CatalogError> {
        let payload = serde_json::to_string(&DeliverableVersionRecordedPayload {
            urn,
            versioned_path,
            content_hash,
        })
        .map_err(|e| CatalogError::Serialization(e.to_string()))?;
        Ok(Self {
            event_type: "DeliverableVersionRecorded".to_string(),
            schema_ver: 1,
            payload,
            causation_id,
            correlation_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stream_id_validation() {
        assert!(validate_stream_id("entry/urn:baoclaw:artifact:proj:1").is_ok());
        assert!(validate_stream_id("deliverable/proj/path/file.txt").is_ok());

        assert!(validate_stream_id("").is_err());
        assert!(validate_stream_id("entry/../urn").is_err());
        assert!(validate_stream_id("../entry").is_err());
        assert!(validate_stream_id("entry/..").is_err());
        assert!(validate_stream_id("entry\\..\\urn").is_err());
        assert!(validate_stream_id("entry\0evil").is_err());
        assert!(validate_stream_id("entry\nevil").is_err());
        assert!(validate_stream_id("entry\revil").is_err());

        let long_id = "a".repeat(513);
        assert!(validate_stream_id(&long_id).is_err());
    }

    #[test]
    fn test_compare_constructors() {
        let c1 = Compare::absent("deliverable/proj/test.txt");
        assert_eq!(c1.expected_version, None);

        let c2 = Compare::at_version("deliverable/proj/test.txt", 3);
        assert_eq!(c2.expected_version, Some(3));

        let c3 = Compare::at_version("deliverable/proj/test.txt", 0);
        assert_eq!(c3.expected_version, None);
    }

    #[test]
    fn test_deliverable_event_constructor() {
        let ev = UncommittedEvent::deliverable_version_recorded(
            "urn:baoclaw:artifact:p:1".to_string(),
            "artifacts/v1.txt".to_string(),
            "abc123hash".to_string(),
            Some("team-1".to_string()),
            Some("run-1".to_string()),
        )
        .unwrap();
        assert_eq!(ev.event_type, "DeliverableVersionRecorded");
        assert!(ev.payload.contains("abc123hash"));
    }
}

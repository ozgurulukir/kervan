use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::engine::catalog::entry::{IndexCategory, IndexEntry};
use crate::engine::catalog::events::types::{
    CatalogEventRecord, EntryInvalidatedPayload, EntryRecordedPayload, EntryRemovedPayload,
    EntryRevalidatedPayload, InputRef,
};
use crate::engine::catalog::CatalogError;

/// In-memory projection state reconstructed from the event log.
#[derive(Default, Clone, Debug)]
pub struct CatalogState {
    pub entries: HashMap<String, IndexEntry>,
    pub by_category: HashMap<IndexCategory, HashSet<String>>,
    pub by_path: HashMap<PathBuf, String>,
    /// content hash → registered URNs (find-by-sha index).
    pub by_content_hash: HashMap<String, HashSet<String>>,
    pub dependents: HashMap<String, HashSet<String>>,
    pub inputs: HashMap<String, Vec<InputRef>>,
    pub deliverable_versions: HashMap<
        String,
        Vec<crate::engine::catalog::events::types::DeliverableVersionRecordedPayload>,
    >,
}

impl CatalogState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Extract URN from stream ID if it starts with "entry/".
    pub fn urn_from_stream(stream_id: &str) -> Option<&str> {
        stream_id.strip_prefix("entry/")
    }
}

/// Pure state transition applying a single persisted event to in-memory state.
pub fn apply(state: &mut CatalogState, event: &CatalogEventRecord) -> Result<(), CatalogError> {
    match event.event_type.as_str() {
        "EntryRecorded" => {
            let payload: EntryRecordedPayload =
                serde_json::from_str(&event.payload).map_err(|e| {
                    CatalogError::Storage(format!(
                        "Cannot apply event: corrupt payload at seq {}: {}",
                        event.seq, e
                    ))
                })?;

            let urn = payload.entry.urn.clone();
            let cat = payload.entry.category;
            let rel = payload.entry.relative_path.clone();

            // Clean up previous registration mappings if updating
            if let Some(prev) = state.entries.get(&urn) {
                if prev.relative_path != rel
                    && state.by_path.get(&prev.relative_path).map(|s| s.as_str()) == Some(&urn)
                {
                    state.by_path.remove(&prev.relative_path);
                }
                if prev.category != cat {
                    if let Some(set) = state.by_category.get_mut(&prev.category) {
                        set.remove(&urn);
                    }
                }
                if let Some(set) = state.by_content_hash.get_mut(&prev.content_hash) {
                    set.remove(&urn);
                    if set.is_empty() {
                        state.by_content_hash.remove(&prev.content_hash);
                    }
                }
                if let Some(prev_inputs) = state.inputs.get(&urn) {
                    for input in prev_inputs {
                        if let Some(deps) = state.dependents.get_mut(&input.urn) {
                            deps.remove(&urn);
                        }
                    }
                }
            }

            state
                .by_category
                .entry(cat)
                .or_default()
                .insert(urn.clone());
            state.by_path.insert(rel, urn.clone());
            state
                .by_content_hash
                .entry(payload.entry.content_hash.clone())
                .or_default()
                .insert(urn.clone());

            // Index upstream -> downstream dependencies
            for input in &payload.inputs {
                if !input.urn.is_empty() {
                    state
                        .dependents
                        .entry(input.urn.clone())
                        .or_default()
                        .insert(urn.clone());
                }
            }
            state.inputs.insert(urn.clone(), payload.inputs);
            state.entries.insert(urn, payload.entry);
        }
        "EntryRemoved" => {
            let _payload: EntryRemovedPayload =
                serde_json::from_str(&event.payload).map_err(|e| {
                    CatalogError::Storage(format!(
                        "Cannot apply event: corrupt payload at seq {}: {}",
                        event.seq, e
                    ))
                })?;

            if let Some(urn) = CatalogState::urn_from_stream(&event.stream_id) {
                if let Some(entry) = state.entries.remove(urn) {
                    if let Some(set) = state.by_category.get_mut(&entry.category) {
                        set.remove(urn);
                    }
                    if state.by_path.get(&entry.relative_path).map(|s| s.as_str()) == Some(urn) {
                        state.by_path.remove(&entry.relative_path);
                    }
                    if let Some(set) = state.by_content_hash.get_mut(&entry.content_hash) {
                        set.remove(urn);
                        if set.is_empty() {
                            state.by_content_hash.remove(&entry.content_hash);
                        }
                    }
                }
                if let Some(prev_inputs) = state.inputs.remove(urn) {
                    for input in prev_inputs {
                        if let Some(deps) = state.dependents.get_mut(&input.urn) {
                            deps.remove(urn);
                        }
                    }
                }
                state.dependents.remove(urn);
            }
        }
        "EntryInvalidated" => {
            let payload: EntryInvalidatedPayload =
                serde_json::from_str(&event.payload).map_err(|e| {
                    CatalogError::Storage(format!(
                        "Cannot apply event: corrupt payload at seq {}: {}",
                        event.seq, e
                    ))
                })?;

            if let Some(urn) = CatalogState::urn_from_stream(&event.stream_id) {
                if let Some(entry) = state.entries.get_mut(urn) {
                    if let Some(obj) = entry.metadata.as_object_mut() {
                        obj.insert("is_dirty".to_string(), serde_json::json!(true));
                        if let Some(ref upstream) = payload.upstream {
                            let dirty_by_arr = obj
                                .entry("dirty_by".to_string())
                                .or_insert_with(|| serde_json::json!([]));
                            if let Some(arr) = dirty_by_arr.as_array_mut() {
                                let val = serde_json::json!(upstream);
                                if !arr.contains(&val) {
                                    arr.push(val);
                                }
                            }
                        }
                    }
                }
            }
        }
        "EntryRevalidated" => {
            let _payload: EntryRevalidatedPayload =
                serde_json::from_str(&event.payload).map_err(|e| {
                    CatalogError::Storage(format!(
                        "Cannot apply event: corrupt payload at seq {}: {}",
                        event.seq, e
                    ))
                })?;

            if let Some(urn) = CatalogState::urn_from_stream(&event.stream_id) {
                if let Some(entry) = state.entries.get_mut(urn) {
                    if let Some(obj) = entry.metadata.as_object_mut() {
                        obj.insert("is_dirty".to_string(), serde_json::json!(false));
                        obj.remove("dirty_by");
                    }
                }
            }
        }
        "DeliverableVersionRecorded" => {
            if let Ok(payload) = serde_json::from_str::<
                crate::engine::catalog::events::types::DeliverableVersionRecordedPayload,
            >(&event.payload)
            {
                if let Some(entry) = state.entries.get_mut(&payload.urn) {
                    if let Some(obj) = entry.metadata.as_object_mut() {
                        let versions = obj
                            .entry("versions".to_string())
                            .or_insert_with(|| serde_json::json!([]));
                        if let Some(arr) = versions.as_array_mut() {
                            let val = serde_json::to_value(&payload).unwrap_or_default();
                            if !arr.contains(&val) {
                                arr.push(val);
                            }
                        }
                    }
                }
                // The snapshot already seeds `deliverable_versions` from each
                // entry's `metadata.versions`. Replaying the full log on top of
                // it must not duplicate those records, so dedup by value here.
                {
                    let versions = state
                        .deliverable_versions
                        .entry(payload.urn.clone())
                        .or_default();
                    if !versions.contains(&payload) {
                        versions.push(payload.clone());
                    }
                }
                if event.stream_id != payload.urn {
                    let versions = state
                        .deliverable_versions
                        .entry(event.stream_id.clone())
                        .or_default();
                    if !versions.contains(&payload) {
                        versions.push(payload);
                    }
                }
            }
        }
        _ => {
            // Unknown event types are ignored forward-compatibly
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::entry::Provenance;
    use chrono::Utc;

    fn make_test_entry(urn: &str) -> IndexEntry {
        IndexEntry {
            urn: urn.to_string(),
            category: IndexCategory::Artifact,
            name: "test".to_string(),
            relative_path: PathBuf::from("a/b.txt"),
            content_hash: "hash1".to_string(),
            size_bytes: 100,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        }
    }

    #[test]
    fn test_apply_entry_recorded_and_removed() {
        let mut state = CatalogState::new();
        let entry = make_test_entry("urn:kervan:artifact:p:1");
        let payload = serde_json::to_string(&EntryRecordedPayload {
            entry: entry.clone(),
            inputs: vec![InputRef {
                urn: "urn:kervan:artifact:p:up".to_string(),
                version: 1,
                content_hash: "uphash".to_string(),
            }],
        })
        .unwrap();

        let event = CatalogEventRecord {
            seq: 1,
            stream_id: "entry/urn:kervan:artifact:p:1".to_string(),
            version: 1,
            event_type: "EntryRecorded".to_string(),
            schema_ver: 1,
            payload,
            causation_id: None,
            correlation_id: None,
            recorded_at: Utc::now().to_rfc3339(),
        };

        apply(&mut state, &event).unwrap();
        assert!(state.entries.contains_key("urn:kervan:artifact:p:1"));
        assert_eq!(
            state.dependents.get("urn:kervan:artifact:p:up").unwrap(),
            &HashSet::from(["urn:kervan:artifact:p:1".to_string()])
        );

        let rm_event = CatalogEventRecord {
            seq: 2,
            stream_id: "entry/urn:kervan:artifact:p:1".to_string(),
            version: 2,
            event_type: "EntryRemoved".to_string(),
            schema_ver: 1,
            payload: "{}".to_string(),
            causation_id: None,
            correlation_id: None,
            recorded_at: Utc::now().to_rfc3339(),
        };

        apply(&mut state, &rm_event).unwrap();
        assert!(!state.entries.contains_key("urn:kervan:artifact:p:1"));
        assert!(state
            .dependents
            .get("urn:kervan:artifact:p:up")
            .map(|s| s.is_empty())
            .unwrap_or(true));
    }

    #[test]
    fn test_corrupt_payload_fails_loudly_with_seq() {
        let mut state = CatalogState::new();
        let corrupt_event = CatalogEventRecord {
            seq: 42,
            stream_id: "entry/urn:kervan:artifact:p:1".to_string(),
            version: 1,
            event_type: "EntryRecorded".to_string(),
            schema_ver: 1,
            payload: "{invalid_json}".to_string(),
            causation_id: None,
            correlation_id: None,
            recorded_at: Utc::now().to_rfc3339(),
        };

        let err = apply(&mut state, &corrupt_event).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("seq 42"),
            "Error message should mention seq 42: {}",
            msg
        );
    }
}

use std::path::Path;

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::events::types::{InputRef, Precondition, UncommittedEvent};
use crate::engine::catalog::events::CatalogEventLog;
use crate::engine::catalog::CatalogError;

/// Reads and parses all `IndexEntry` objects from a `catalog.jsonl` snapshot file (#510).
pub fn import_catalog_snapshot(jsonl_path: &Path) -> Result<Vec<IndexEntry>, CatalogError> {
    if !jsonl_path.exists() {
        return Ok(Vec::new());
    }
    let content = std::fs::read_to_string(jsonl_path).map_err(CatalogError::Io)?;
    let mut entries = Vec::new();
    for (line_num, raw_line) in content.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let entry: IndexEntry = serde_json::from_str(line).map_err(|e| {
            CatalogError::Storage(format!(
                "Cannot import catalog snapshot at {}:{}: corrupt entry JSON: {}",
                jsonl_path.display(),
                line_num + 1,
                e
            ))
        })?;
        entries.push(entry);
    }
    Ok(entries)
}

/// Performs an idempotent, one-time import of legacy `catalog.jsonl` into an empty event log.
pub fn import_legacy_catalog_if_empty(
    log: &CatalogEventLog,
    jsonl_path: &Path,
) -> Result<usize, CatalogError> {
    if !jsonl_path.exists() {
        return Ok(0);
    }

    // Only import if the event log is completely empty
    if log.last_seq()? > 0 {
        return Ok(0);
    }

    let content = std::fs::read_to_string(jsonl_path).map_err(CatalogError::Io)?;
    let mut imported = 0;

    for (line_num, raw_line) in content.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        let entry: IndexEntry = serde_json::from_str(line).map_err(|e| {
            CatalogError::Storage(format!(
                "Cannot import legacy catalog at {}:{}: corrupt entry JSON: {}",
                jsonl_path.display(),
                line_num + 1,
                e
            ))
        })?;

        let mut inputs = Vec::new();
        if let Some(deps) = entry
            .metadata
            .get("dependencies")
            .and_then(|d| d.as_array())
        {
            for d in deps {
                if let Some(dep_urn) = d.as_str() {
                    let trimmed = dep_urn.trim();
                    if !trimmed.is_empty() {
                        inputs.push(InputRef {
                            urn: trimmed.to_string(),
                            version: 1,
                            content_hash: String::new(),
                        });
                    }
                }
            }
        }

        let stream_id = format!("entry/{}", entry.urn);
        let event = UncommittedEvent::entry_recorded(entry, inputs, None, None)?;

        log.append(&stream_id, Precondition::Absent, vec![event])?;
        imported += 1;
    }

    Ok(imported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::path::PathBuf;
    use tempfile::tempdir;

    use crate::engine::catalog::entry::{IndexCategory, Provenance};

    fn make_test_entry(urn: &str) -> IndexEntry {
        IndexEntry {
            urn: urn.to_string(),
            category: IndexCategory::Artifact,
            name: "legacy".to_string(),
            relative_path: PathBuf::from("legacy/item.txt"),
            content_hash: "hash00".to_string(),
            size_bytes: 55,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({
                "dependencies": ["urn:kervan:artifact:upstream:1"]
            }),
        }
    }

    #[test]
    fn test_import_idempotent() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("events.db");
        let jsonl_path = dir.path().join("catalog.jsonl");

        let entry1 = make_test_entry("urn:kervan:artifact:p:1");
        let entry2 = make_test_entry("urn:kervan:artifact:p:2");

        let content = format!(
            "{}\n{}\n",
            serde_json::to_string(&entry1).unwrap(),
            serde_json::to_string(&entry2).unwrap()
        );
        std::fs::write(&jsonl_path, content).unwrap();

        let log = CatalogEventLog::open(&db_path).unwrap();

        // First import should succeed
        let count = import_legacy_catalog_if_empty(&log, &jsonl_path).unwrap();
        assert_eq!(count, 2);
        assert_eq!(log.last_seq().unwrap(), 2);

        // Second import should be a no-op (idempotent)
        let count2 = import_legacy_catalog_if_empty(&log, &jsonl_path).unwrap();
        assert_eq!(count2, 0);
        assert_eq!(log.last_seq().unwrap(), 2);
    }
}

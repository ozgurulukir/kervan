use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::memory::{MemoryCategory, MemoryEntry};

/// Unified discovery hit spanning cognitive memory, decisions, incidents, and fleet deliverables.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UnifiedSearchHit {
    pub kind: String,
    pub badge: String,
    pub title: String,
    pub project: String,
    pub reference: String,
    pub score: f64,
    pub snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freshness_badge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_fresh: Option<bool>,
    #[serde(default)]
    pub locality: crate::tools::trait_def::ExecutionLocality,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_pubkey_fingerprint: Option<String>,
    pub metadata: Value,
}

/// Truncate `s` to at most `max_bytes` without slicing inside a multi-byte UTF-8 character.
pub fn truncate_to_char_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        s
    } else {
        let mut idx = max_bytes;
        while idx > 0 && !s.is_char_boundary(idx) {
            idx -= 1;
        }
        &s[..idx]
    }
}

/// Classify a memory entry into a typed hit with badges and snippet.
pub fn classify_memory_entry(entry: &MemoryEntry, project: &str) -> UnifiedSearchHit {
    let (kind, badge) = if entry.category == MemoryCategory::Decision {
        ("decision".to_string(), "[DECISION]".to_string())
    } else if entry.source.starts_with("incident:") {
        ("incident".to_string(), "[INCIDENT]".to_string())
    } else if entry.category == MemoryCategory::Preference {
        ("preference".to_string(), "[PREFERENCE]".to_string())
    } else if entry.category == MemoryCategory::Experience {
        ("experience".to_string(), "[EXPERIENCE]".to_string())
    } else {
        ("fact".to_string(), "[FACT]".to_string())
    };

    let title = entry
        .content
        .lines()
        .next()
        .unwrap_or(&entry.content)
        .trim_start_matches('#')
        .trim()
        .to_string();

    let snippet = if entry.content.len() > 160 {
        format!("{}...", truncate_to_char_boundary(&entry.content, 157))
    } else {
        entry.content.clone()
    };

    UnifiedSearchHit {
        kind,
        badge,
        title,
        project: project.to_string(),
        reference: format!("memory:{}", entry.id),
        score: entry.importance,
        snippet,
        freshness_badge: None,
        is_fresh: None,
        locality: crate::tools::trait_def::ExecutionLocality::Local,
        owner_pubkey_fingerprint: None,
        metadata: json!({
            "memory_id": entry.id,
            "source": entry.source,
            "category": entry.category.to_string(),
            "created_at": entry.created_at,
            "recall_count": entry.recall_count,
        }),
    }
}

/// Match and score a catalog deliverable entry against query terms.
pub fn match_deliverable_entry(
    entry: &IndexEntry,
    terms: &[String],
    project: &str,
) -> Option<UnifiedSearchHit> {
    if terms.is_empty() {
        return None;
    }
    let name_lower = entry.name.to_lowercase();
    let path_lower = entry.relative_path.to_string_lossy().to_lowercase();
    let desc_lower = entry
        .metadata
        .get("description")
        .and_then(|d| d.as_str())
        .unwrap_or("")
        .to_lowercase();

    let mut matches = 0usize;
    for term in terms {
        if name_lower.contains(term) || path_lower.contains(term) || desc_lower.contains(term) {
            matches += 1;
        }
    }

    if matches == 0 {
        return None;
    }

    let is_dirty = entry
        .metadata
        .get("is_dirty")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_fresh = !is_dirty;
    let freshness_badge = if is_fresh { "🟢 Fresh" } else { "🔴 Stale" };

    let snippet = entry
        .metadata
        .get("description")
        .and_then(|d| d.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| entry.relative_path.display().to_string());

    let match_ratio = matches as f64 / terms.len() as f64;
    let score = (match_ratio * 0.85) + if is_fresh { 0.15 } else { 0.0 };

    Some(UnifiedSearchHit {
        kind: "deliverable".to_string(),
        badge: "[DELIVERABLE]".to_string(),
        title: entry.name.clone(),
        project: project.to_string(),
        reference: entry.urn.clone(),
        score,
        snippet,
        freshness_badge: Some(freshness_badge.to_string()),
        is_fresh: Some(is_fresh),
        locality: crate::tools::trait_def::ExecutionLocality::Local,
        owner_pubkey_fingerprint: None,
        metadata: json!({
            "category": entry.category.to_string(),
            "path": entry.relative_path.display().to_string(),
            // #208 W6: sensitive-stamped entries carry their tier gate onto
            // the mesh search item so the serving node can drop them for
            // lower-tier peers.
            "min_viewer_tier": entry
                .metadata
                .get(crate::engine::catalog::federation::tier_gate::MIN_VIEWER_TIER_KEY)
                .cloned(),
        }),
    })
}

/// Build human-readable markdown summary for search hits.
pub fn format_unified_summary(query: &str, hits: &[UnifiedSearchHit]) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "### Unified Search Results for '{}' ({} found)",
        query,
        hits.len()
    ));
    for hit in hits {
        let status = hit.freshness_badge.as_deref().unwrap_or("");
        let status_part = if status.is_empty() {
            String::new()
        } else {
            format!(" {}", status)
        };
        let locality_part = match &hit.locality {
            crate::tools::trait_def::ExecutionLocality::Remote { node_alias, .. } => {
                format!(" [Locality: Remote @ {}]", node_alias)
            }
            crate::tools::trait_def::ExecutionLocality::Local => String::new(),
        };
        lines.push(format!(
            "- **{}** {}{}{} (Score: {:.2})\n  *Project*: `{}` | *Ref*: `{}`\n  > {}",
            hit.badge,
            hit.title,
            locality_part,
            status_part,
            hit.score,
            hit.project,
            hit.reference,
            hit.snippet
        ));
    }
    lines.join("\n")
}

impl From<&crate::mesh::search::UnifiedSearchResultItem> for UnifiedSearchHit {
    fn from(item: &crate::mesh::search::UnifiedSearchResultItem) -> Self {
        let badge = match item.category.as_str() {
            "deliverable" | "artifact" => "[DELIVERABLE]",
            "decision" => "[DECISION]",
            "incident" => "[INCIDENT]",
            "preference" => "[PREFERENCE]",
            "experience" => "[EXPERIENCE]",
            _ => "[FACT]",
        };
        UnifiedSearchHit {
            kind: item.category.clone(),
            badge: badge.to_string(),
            title: item.title.clone(),
            project: item.project.clone(),
            reference: item.urn.clone(),
            score: item.score,
            snippet: item.summary.clone(),
            freshness_badge: None,
            is_fresh: None,
            locality: item.locality.clone(),
            owner_pubkey_fingerprint: item.owner_pubkey_fingerprint.clone(),
            metadata: json!({
                "locality": item.locality,
                "owner_pubkey_fingerprint": item.owner_pubkey_fingerprint,
            }),
        }
    }
}

impl From<&UnifiedSearchHit> for crate::mesh::search::UnifiedSearchResultItem {
    fn from(hit: &UnifiedSearchHit) -> Self {
        crate::mesh::search::UnifiedSearchResultItem {
            urn: hit.reference.clone(),
            title: hit.title.clone(),
            summary: hit.snippet.clone(),
            score: hit.score,
            category: hit.kind.clone(),
            project: hit.project.clone(),
            locality: hit.locality.clone(),
            owner_pubkey_fingerprint: hit.owner_pubkey_fingerprint.clone(),
            // Present-but-non-string stamps are stringified so the
            // federated gate parses and fails closed on them (never
            // widened to unstamped).
            min_viewer_tier: match hit
                .metadata
                .get(crate::engine::catalog::federation::tier_gate::MIN_VIEWER_TIER_KEY)
            {
                None => None,
                Some(v) if v.is_null() => None,
                Some(v) => Some(
                    v.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string()),
                ),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_to_char_boundary_multibyte() {
        // CJK 3-byte characters
        let s = "你好世界，这是一段很长的测试中文字符串用于验证边界截断不会产生恐慌。".repeat(10);
        let truncated = truncate_to_char_boundary(&s, 157);
        assert!(truncated.len() <= 157);
        // Slicing must not panic
        let _ = format!("{}...", truncated);

        // 4-byte emojis
        let emojis = "🚀🎉🦀✨🔥".repeat(40);
        let truncated_emojis = truncate_to_char_boundary(&emojis, 157);
        assert!(truncated_emojis.len() <= 157);
        let _ = format!("{}...", truncated_emojis);
    }
}

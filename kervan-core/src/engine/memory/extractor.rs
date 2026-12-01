//! Heuristic ADR/RFC Markdown Decision Extractor.
//!
//! Inspects architectural deliverables, design specifications, and RFCs,
//! extracting structured decision records (Context, Decision, Consequences)
//! for automated ingestion into [`crate::engine::memory::MemoryStore`].

use std::path::Path;

use crate::engine::memory::store::MemoryStore;
use crate::engine::security::validate_memory_content;

/// A parsed architectural decision record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedDecision {
    /// Title or identifier of the decision (e.g. "ADR-001: SQLite Event Log" or "Cache Layer Architecture").
    pub title: String,
    /// The core architectural decision statement.
    pub decision: String,
    /// The context or problem driving the decision (optional).
    pub context: Option<String>,
    /// The consequences, trade-offs, or implications (optional).
    pub consequences: Option<String>,
    /// Document or decision status (e.g. "Accepted", "Proposed", "Superseded").
    pub status: Option<String>,
}

impl ExtractedDecision {
    /// Synthesize into a concise, token-bounded memory content string suitable for
    /// long-term memory prompt fragments and retrieval.
    pub fn to_memory_content(&self) -> String {
        let mut parts = Vec::new();
        let clean_title = self.title.trim();
        if !clean_title.is_empty() {
            parts.push(format!("[{}]", clean_title));
        }

        let clean_decision = self.decision.trim();
        if !clean_decision.is_empty() {
            parts.push(clean_decision.to_string());
        }

        if let Some(ref ctx) = self.context {
            let clean_ctx = ctx.trim();
            if !clean_ctx.is_empty() {
                // Keep context bounded (max 280 chars) to prevent prompt bloat
                let bounded_ctx = if clean_ctx.chars().count() > 280 {
                    let truncated: String = clean_ctx.chars().take(280).collect();
                    format!("{}...", truncated)
                } else {
                    clean_ctx.to_string()
                };
                parts.push(format!("Context: {}", bounded_ctx));
            }
        }

        if let Some(ref con) = self.consequences {
            let clean_con = con.trim();
            if !clean_con.is_empty() {
                // Keep consequences bounded (max 280 chars)
                let bounded_con = if clean_con.chars().count() > 280 {
                    let truncated: String = clean_con.chars().take(280).collect();
                    format!("{}...", truncated)
                } else {
                    clean_con.to_string()
                };
                parts.push(format!("Consequences: {}", bounded_con));
            }
        }

        let raw = parts.join(" ");
        // Sanitize invisible unicode and control characters
        raw.chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect()
    }
}

/// Heuristic parser for extracting architectural decisions from markdown.
pub struct DecisionExtractor;

impl DecisionExtractor {
    /// Returns true if the file path indicates an architectural deliverable.
    pub fn is_architectural_path(path: &Path) -> bool {
        let path_str = path.to_string_lossy().to_lowercase();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();

        // Must be markdown
        if !file_name.ends_with(".md") && !file_name.ends_with(".markdown") {
            return false;
        }

        // Direct filename matches
        if file_name.starts_with("adr-")
            || file_name.starts_with("rfc-")
            || file_name.ends_with(".adr.md")
            || file_name.ends_with("-adr.md")
            || file_name.starts_with("spec-")
            || file_name.starts_with("architecture-")
            || file_name == "adr.md"
            || file_name == "rfc.md"
            || file_name == "architecture.md"
        {
            return true;
        }

        // Directory path matches
        path_str.contains("docs/adr/")
            || path_str.contains("docs/architecture/")
            || path_str.contains("docs/rfcs/")
            || path_str.contains("docs/rfc/")
            || path_str.contains("architecture/")
            || path_str.contains("specs/")
            || path_str.contains("design/")
    }

    /// Returns true if markdown content contains frontmatter or section headers
    /// indicative of architectural decisions.
    pub fn is_architectural_content(content: &str) -> bool {
        let lower = content.to_lowercase();

        // 1. Check YAML frontmatter: type: adr | rfc | architecture | decision
        if let Some(rest) = lower.strip_prefix("---") {
            if let Some(end_idx) = rest.find("---") {
                let frontmatter = &rest[..end_idx];
                if frontmatter.contains("type: adr")
                    || frontmatter.contains("type: \"adr\"")
                    || frontmatter.contains("type: rfc")
                    || frontmatter.contains("type: \"rfc\"")
                    || frontmatter.contains("type: architecture")
                    || frontmatter.contains("type: decision")
                    || frontmatter.contains("category: architecture")
                    || frontmatter.contains("category: decision")
                {
                    return true;
                }
            }
        }

        // 2. Explicit ADR / RFC title headers
        if lower.contains("# architectural decision record")
            || lower.contains("# architecture decision record")
            || lower.contains("# adr-")
            || lower.contains("# rfc-")
            || lower.contains("## architectural decisions")
            || lower.contains("## key decisions")
            || lower.contains("## architectural choice")
        {
            return true;
        }

        // 3. Classical MADR / Nygard section header pairs: Context + Decision + Consequences
        let has_context = lower.contains("## context") || lower.contains("### context");
        let has_decision = lower.contains("## decision")
            || lower.contains("### decision")
            || lower.contains("## decision outcome")
            || lower.contains("### decision outcome");
        let has_consequences =
            lower.contains("## consequences") || lower.contains("### consequences");

        (has_context && has_decision) || (has_decision && has_consequences)
    }

    /// Extract all decisions from the given markdown deliverable content.
    pub fn extract(content: &str, path_hint: Option<&Path>) -> Vec<ExtractedDecision> {
        let is_path_match = path_hint.map(Self::is_architectural_path).unwrap_or(false);
        let is_content_match = Self::is_architectural_content(content);

        // If neither path nor content matches, skip non-architectural content
        if !is_path_match && !is_content_match {
            return Vec::new();
        }

        let (frontmatter_title, frontmatter_status, body) = Self::parse_frontmatter(content);

        // Filter out fenced code blocks so code snippets don't confuse heading extraction
        let stripped_body = Self::strip_fenced_code_blocks(&body);

        let mut decisions = Vec::new();

        // Title precedence: explicit frontmatter title -> top-level # H1 -> file stem fallback
        let main_title = frontmatter_title
            .or_else(|| Self::extract_document_title(&stripped_body))
            .unwrap_or_else(|| {
                path_hint
                    .and_then(|p| p.file_stem().and_then(|s| s.to_str()))
                    .map(|s| s.replace(['-', '_'], " "))
                    .unwrap_or_else(|| "Architectural Decision".to_string())
            });

        let status = frontmatter_status.or_else(|| Self::extract_status(&stripped_body));

        // Strategy A: Bulleted list under "Key Decisions" / "Architectural Decisions"
        if let Some(bullet_decisions) =
            Self::extract_bullet_decisions(&stripped_body, &main_title, status.as_deref())
        {
            decisions.extend(bullet_decisions);
        }

        // Strategy B: Standard MADR / Nygard ADR parsing (## Decision, ## Context, ## Consequences)
        if decisions.is_empty() {
            if let Some(decision_text) = Self::extract_section(&stripped_body, "decision") {
                let context_text = Self::extract_section(&stripped_body, "context");
                let consequences_text = Self::extract_section(&stripped_body, "consequences");

                if !decision_text.trim().is_empty() {
                    decisions.push(ExtractedDecision {
                        title: main_title.clone(),
                        decision: decision_text,
                        context: context_text,
                        consequences: consequences_text,
                        status: status.clone(),
                    });
                }
            }
        }

        // Strategy C: Multiple decision subsections (### Decision 1, ### Decision 2, etc.)
        if decisions.is_empty() {
            let sub_decisions =
                Self::extract_subsections(&stripped_body, &main_title, status.as_deref());
            if !sub_decisions.is_empty() {
                decisions.extend(sub_decisions);
            }
        }

        decisions
    }

    /// Parse YAML frontmatter metadata if present.
    fn parse_frontmatter(content: &str) -> (Option<String>, Option<String>, String) {
        let trimmed = content.trim_start();
        if !trimmed.starts_with("---") {
            return (None, None, content.to_string());
        }

        let after_opening = &trimmed[3..];
        if let Some(close_idx) = after_opening.find("\n---") {
            let fm_block = &after_opening[..close_idx];
            let remaining = after_opening[close_idx + 4..].trim_start();

            let mut title = None;
            let mut status = None;

            for line in fm_block.lines() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("title:") {
                    title = Some(rest.trim().trim_matches('"').trim_matches('\'').to_string());
                } else if let Some(rest) = line.strip_prefix("status:") {
                    status = Some(rest.trim().trim_matches('"').trim_matches('\'').to_string());
                }
            }

            return (title, status, remaining.to_string());
        }

        (None, None, content.to_string())
    }

    /// Strip fenced code blocks (``` ... ```) to prevent headers inside code snippets
    /// from being mistaken for document section headers.
    fn strip_fenced_code_blocks(text: &str) -> String {
        let mut lines = Vec::new();
        let mut in_fence = false;

        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if !in_fence {
                lines.push(line);
            }
        }

        lines.join("\n")
    }

    /// Extract document top-level H1 title (# Title).
    fn extract_document_title(text: &str) -> Option<String> {
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("# ") {
                let title = rest.trim();
                if !title.is_empty() {
                    return Some(title.to_string());
                }
            }
        }
        None
    }

    /// Extract status value under Status heading.
    fn extract_status(text: &str) -> Option<String> {
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let trimmed = line.trim().to_lowercase();
            if trimmed == "# status" || trimmed == "## status" || trimmed == "### status" {
                // Find next non-empty line
                for next_line in &lines[i + 1..] {
                    let next_trimmed = next_line.trim();
                    if next_trimmed.is_empty() {
                        continue;
                    }
                    if next_trimmed.starts_with('#') {
                        break;
                    }
                    return Some(next_trimmed.to_string());
                }
            }
        }
        None
    }

    /// Extract content under a specific section heading (e.g. "decision", "context", "consequences").
    fn extract_section(text: &str, target_name: &str) -> Option<String> {
        let lines: Vec<&str> = text.lines().collect();
        let mut in_section = false;
        let mut collected: Vec<&str> = Vec::new();
        let mut section_level = 2usize;

        for line in lines {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                let header_level = trimmed.chars().take_while(|&c| c == '#').count();
                let heading_title = trimmed[header_level..].trim().to_lowercase();

                if in_section {
                    // Reached next section of equal or higher level
                    if header_level <= section_level {
                        break;
                    }
                } else if heading_title == target_name
                    || heading_title.starts_with(&format!("{} ", target_name))
                    || heading_title.starts_with(&format!("{}:", target_name))
                    || heading_title == format!("{} outcome", target_name)
                {
                    in_section = true;
                    section_level = header_level;
                    continue;
                }
            } else if in_section {
                collected.push(line);
            }
        }

        if in_section && !collected.is_empty() {
            let joined = collected.join("\n").trim().to_string();
            if !joined.is_empty() {
                return Some(joined);
            }
        }

        None
    }

    /// Extract multiple decision subsections if document uses ### Decision: <Title>.
    fn extract_subsections(
        text: &str,
        doc_title: &str,
        default_status: Option<&str>,
    ) -> Vec<ExtractedDecision> {
        let lines: Vec<&str> = text.lines().collect();
        let mut results = Vec::new();
        let mut current_title: Option<String> = None;
        let mut current_lines: Vec<&str> = Vec::new();

        for line in lines {
            let trimmed = line.trim();
            if trimmed.starts_with("### ") || trimmed.starts_with("## ") {
                let header_level = trimmed.chars().take_while(|&c| c == '#').count();
                let heading_title = trimmed[header_level..].trim();
                let heading_lower = heading_title.to_lowercase();

                if heading_lower.contains("decision") {
                    if let Some(prev_title) = current_title.take() {
                        let text_block = current_lines.join("\n").trim().to_string();
                        if !text_block.is_empty() {
                            results.push(ExtractedDecision {
                                title: format!("{}: {}", doc_title, prev_title),
                                decision: text_block,
                                context: None,
                                consequences: None,
                                status: default_status.map(|s| s.to_string()),
                            });
                        }
                    }
                    current_title = Some(heading_title.to_string());
                    current_lines.clear();
                    continue;
                } else if current_title.is_some() && header_level <= 3 {
                    // Next non-decision major heading closes current subsection
                    let prev_title = current_title.take().unwrap();
                    let text_block = current_lines.join("\n").trim().to_string();
                    if !text_block.is_empty() {
                        results.push(ExtractedDecision {
                            title: format!("{}: {}", doc_title, prev_title),
                            decision: text_block,
                            context: None,
                            consequences: None,
                            status: default_status.map(|s| s.to_string()),
                        });
                    }
                    current_lines.clear();
                }
            }

            if current_title.is_some() {
                current_lines.push(line);
            }
        }

        if let Some(prev_title) = current_title {
            let text_block = current_lines.join("\n").trim().to_string();
            if !text_block.is_empty() {
                results.push(ExtractedDecision {
                    title: format!("{}: {}", doc_title, prev_title),
                    decision: text_block,
                    context: None,
                    consequences: None,
                    status: default_status.map(|s| s.to_string()),
                });
            }
        }

        results
    }

    /// Extract bullet point decisions under "## Key Decisions" or "## Architectural Decisions".
    fn extract_bullet_decisions(
        text: &str,
        doc_title: &str,
        default_status: Option<&str>,
    ) -> Option<Vec<ExtractedDecision>> {
        let section_content = Self::extract_section(text, "key decisions")
            .or_else(|| Self::extract_section(text, "architectural decisions"))?;

        let mut decisions = Vec::new();
        for line in section_content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('-') || trimmed.starts_with('*') {
                let bullet = trimmed[1..].trim();
                if bullet.len() > 10 {
                    decisions.push(ExtractedDecision {
                        title: doc_title.to_string(),
                        decision: bullet.to_string(),
                        context: None,
                        consequences: None,
                        status: default_status.map(|s| s.to_string()),
                    });
                }
            }
        }

        if !decisions.is_empty() {
            Some(decisions)
        } else {
            None
        }
    }
}

/// Decision-provenance URN for a harvested deliverable, shared by the team
/// harvest pipeline and `kervan-team catalog extract-decisions`.
///
/// `MemoryStore::upsert_deliverable_decision` dedups on exact source-string
/// equality, so every writer must mint the key through this one function:
/// keying on the timestamped artifact URN would duplicate the decision on
/// every revision, and ad-hoc key formats silently fork the idempotency
/// contract. Sanitization stays inside
/// [`IndexEntry::build_urn`](crate::engine::catalog::IndexEntry::build_urn).
pub fn decision_provenance_urn(project_slug: &str, agent_id: &str, pointer_rel: &str) -> String {
    crate::engine::catalog::IndexEntry::build_urn(
        crate::engine::catalog::IndexCategory::Artifact,
        project_slug,
        &format!("{}-{}", agent_id, pointer_rel),
    )
}

/// Rebuild the decision provenance URN from a persisted catalog artifact
/// entry, mirroring the harvest pipeline's keying.
///
/// Returns `None` for entries without a pointer path or agent id (mesh CAS
/// publications, layer scans, legacy imports): callers must fall back to the
/// raw catalog URN rather than inventing a third key format. The stored
/// `pointer_path` string is fed through verbatim — re-deriving it via
/// `PathBuf` could re-normalize separators and break byte-identity with the
/// pipeline's key.
pub fn decision_provenance_urn_from_entry(
    entry: &crate::engine::catalog::IndexEntry,
) -> Option<String> {
    let pointer = entry.metadata.get("pointer_path")?.as_str()?;
    let agent_id = entry.provenance.agent_id.as_deref()?;
    Some(decision_provenance_urn(
        &entry.provenance.project_slug,
        agent_id,
        pointer,
    ))
}

/// Truthful per-outcome counts from one
/// [`process_and_upsert_deliverable_decisions`] run.
///
/// `extracted` counts what parsing produced; the remaining counters reconcile
/// where every extraction went, so callers can report persistence honestly
/// instead of equating "extracted" with "persisted".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecisionPersistSummary {
    /// Decisions produced by [`DecisionExtractor::extract`].
    pub extracted: usize,
    /// New memory entries created in the store.
    pub created: usize,
    /// Existing entries updated in place. Identical-content no-ops count here
    /// too: the store reports them as `created: false` idempotent outcomes,
    /// which are "already up to date" from the caller's perspective.
    pub updated: usize,
    /// Decisions dropped because `validate_memory_content` rejected them.
    pub rejected: usize,
    /// Decisions whose store write errored (each already logged to stderr).
    pub failed: usize,
    /// Decisions skipped before persistence (empty memory content).
    pub skipped: usize,
}

/// Orchestrator helper: parses deliverable content and idempotently upserts extracted
/// decisions into the target [`MemoryStore`].
///
/// Gated by `memory.decision_extraction` in the store's `DecayConfig`: when
/// `enabled` is false no extraction or persistence happens. Persisted decisions
/// receive `min_importance` (default 0.85, clamped to 0.0–1.0).
///
/// Returns a [`DecisionPersistSummary`] with truthful semantics per outcome:
/// `extracted` is what parsing produced, `created` / `updated` reflect actual
/// store writes (identical-content no-ops count under `updated`), and
/// `rejected` / `failed` / `skipped` account for every extraction that did
/// NOT reach the store, so `extracted == created + updated + rejected +
/// failed + skipped` always reconciles.
pub async fn process_and_upsert_deliverable_decisions(
    content: &str,
    urn: &str,
    path_hint: Option<&Path>,
    store: &MemoryStore,
) -> DecisionPersistSummary {
    let extraction_cfg = store.decay_config().decision_extraction;
    if !extraction_cfg.enabled {
        return DecisionPersistSummary::default();
    }
    let min_importance = extraction_cfg.min_importance.clamp(0.0, 1.0);

    let decisions = DecisionExtractor::extract(content, path_hint);
    if decisions.is_empty() {
        return DecisionPersistSummary::default();
    }

    let source = format!("deliverable:{}", urn);
    let mut summary = DecisionPersistSummary {
        extracted: decisions.len(),
        ..DecisionPersistSummary::default()
    };

    for (idx, decision) in decisions.iter().enumerate() {
        let memory_content = decision.to_memory_content();
        if memory_content.trim().is_empty() {
            summary.skipped += 1;
            continue;
        }

        // Validate content against memory security rules before attempting persistence
        if let Err(e) = validate_memory_content(&memory_content) {
            crate::log_lifecycle!(
                warn,
                "[decision-extractor] Warning: rejected decision from '{}': {}",
                urn,
                e
            );
            summary.rejected += 1;
            continue;
        }

        // Sub-index source if multiple decisions exist in a single document
        let decision_source = if decisions.len() > 1 {
            format!("{}:#{}", source, idx + 1)
        } else {
            source.clone()
        };

        // Decisions start with the configured importance (default 0.85)
        match store
            .upsert_deliverable_decision(&decision_source, memory_content, min_importance)
            .await
        {
            Ok(outcome) => {
                // `created: false` covers both the in-place content update and
                // the identical-content no-op; the store treats the no-op as an
                // idempotent "already up to date" outcome, so it counts under
                // `updated` as well.
                if outcome.created {
                    summary.created += 1;
                } else {
                    summary.updated += 1;
                }
            }
            Err(e) => {
                crate::log_lifecycle!(
                    error,
                    "[decision-extractor] Error upserting decision from '{}': {}",
                    urn,
                    e
                );
                summary.failed += 1;
            }
        }
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_architectural_path() {
        assert!(DecisionExtractor::is_architectural_path(Path::new(
            "docs/adr/0001-record.md"
        )));
        assert!(DecisionExtractor::is_architectural_path(Path::new(
            "rfc-002.md"
        )));
        assert!(DecisionExtractor::is_architectural_path(Path::new(
            "docs/architecture/rfc-cache.md"
        )));
        assert!(DecisionExtractor::is_architectural_path(Path::new(
            "0003-event-bus.adr.md"
        )));
        assert!(DecisionExtractor::is_architectural_path(Path::new(
            "specs/api-contract.md"
        )));

        // Non-architectural paths
        assert!(!DecisionExtractor::is_architectural_path(Path::new(
            "src/main.rs"
        )));
        assert!(!DecisionExtractor::is_architectural_path(Path::new(
            "README.md"
        )));
        assert!(!DecisionExtractor::is_architectural_path(Path::new(
            "package.json"
        )));
    }

    #[test]
    fn test_is_architectural_content() {
        let adr_markdown = r#"# ADR-001: SQLite Event Log
## Context
We need concurrency safety.
## Decision
Adopt SQLite append-only log.
## Consequences
Fast transactions."#;
        assert!(DecisionExtractor::is_architectural_content(adr_markdown));

        let frontmatter_markdown = r#"---
type: adr
title: Use In-Memory Bus
---
# Document
Content here."#;
        assert!(DecisionExtractor::is_architectural_content(
            frontmatter_markdown
        ));

        let non_arch = "# Readme\nThis is a simple project.\nRun cargo test.";
        assert!(!DecisionExtractor::is_architectural_content(non_arch));
    }

    #[test]
    fn test_extract_standard_adr() {
        let content = r#"# ADR-001: SQLite Append-Only Log

## Status
Accepted

## Context
JSONL catalog files suffered from concurrent write race conditions.

## Decision
We adopt SQLite in WAL mode for catalog-events.db.

## Consequences
Deterministic event replay and atomic compare-and-swap."#;

        let decisions = DecisionExtractor::extract(content, Some(Path::new("docs/adr/0001.md")));
        assert_eq!(decisions.len(), 1);

        let d = &decisions[0];
        assert_eq!(d.title, "ADR-001: SQLite Append-Only Log");
        assert_eq!(d.status.as_deref(), Some("Accepted"));
        assert!(d.decision.contains("We adopt SQLite in WAL mode"));
        assert!(d
            .context
            .as_ref()
            .unwrap()
            .contains("concurrent write race"));
        assert!(d
            .consequences
            .as_ref()
            .unwrap()
            .contains("Deterministic event replay"));

        let mem_str = d.to_memory_content();
        assert!(mem_str.contains("[ADR-001: SQLite Append-Only Log]"));
        assert!(mem_str.contains("We adopt SQLite in WAL mode"));
        assert!(mem_str.contains("Context:"));
        assert!(mem_str.contains("Consequences:"));
    }

    #[test]
    fn test_extract_with_frontmatter() {
        let content = r#"---
type: rfc
title: Single Daemon In-Memory Event Bus
status: Proposed
---

# Architecture RFC

## Context
Cross-workspace invalidations must be instant.

## Decision
Implement Tokio broadcast inside the single daemon process.

## Consequences
Zero socket polling overhead."#;

        let decisions = DecisionExtractor::extract(content, None);
        assert_eq!(decisions.len(), 1);

        let d = &decisions[0];
        assert_eq!(d.title, "Single Daemon In-Memory Event Bus");
        assert_eq!(d.status.as_deref(), Some("Proposed"));
        assert!(d.decision.contains("Implement Tokio broadcast"));
    }

    #[test]
    fn test_extract_bullet_key_decisions() {
        let content = r#"# Cache Redesign

Overview of caching strategy.

## Key Decisions
- **Cache Size**: Set maximum cache size to 64MB in memory.
- **Eviction Policy**: Use LRU eviction with TTL expiration."#;

        let decisions =
            DecisionExtractor::extract(content, Some(Path::new("docs/architecture/cache.md")));
        assert_eq!(decisions.len(), 2);
        assert!(decisions[0]
            .decision
            .contains("Set maximum cache size to 64MB"));
        assert!(decisions[1].decision.contains("Use LRU eviction"));
    }

    #[test]
    fn test_strip_code_blocks_prevents_false_headings() {
        let content = r#"# Sample Guide

```markdown
## Context
This is fake code context.
## Decision
Fake code decision.
```

## Context
Real context.

## Decision
Real architectural decision.

## Consequences
Real consequences."#;

        let decisions = DecisionExtractor::extract(content, Some(Path::new("rfc-test.md")));
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].decision, "Real architectural decision.");
    }
}

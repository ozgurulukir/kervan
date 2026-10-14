//! Cross-project causality tree stitching.
//! Connects W3C PROV causal graphs across projects, enabling seamless
//! `why` root-cause traces from downstream applications to upstream library commits.

use std::collections::HashSet;

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::history::{CausalStep, WhyExplanation};
use crate::engine::catalog::CatalogError;

use super::FederatedCatalog;

/// Stitch upstream cross-project causality steps into a downstream `WhyExplanation`.
pub async fn stitch_cross_project_why(
    federation: &FederatedCatalog,
    downstream_urn: &str,
    mut explanation: WhyExplanation,
    at: Option<&str>,
) -> Result<WhyExplanation, CatalogError> {
    let downstream_project = match IndexEntry::parse_urn(downstream_urn) {
        Ok((_, p, _)) => p,
        Err(_) => return Ok(explanation),
    };

    let mut visited = HashSet::new();
    visited.insert(downstream_urn.to_string());

    // Collect external URN candidates from root_cause or causal chain steps
    let mut external_candidates: Vec<String> = Vec::new();

    if let Some(ref root) = explanation.root_cause {
        let clean_root = root.split(' ').next().unwrap_or(root);
        if clean_root.starts_with("urn:baoclaw:") && !visited.contains(clean_root) {
            if let Ok((_, p, _)) = IndexEntry::parse_urn(clean_root) {
                if p != downstream_project {
                    external_candidates.push(clean_root.to_string());
                }
            }
        }
    }

    for step in &explanation.chain {
        let node_urn = step.node.split(' ').next().unwrap_or(&step.node);
        if node_urn.starts_with("urn:baoclaw:") && !visited.contains(node_urn) {
            if let Ok((_, p, _)) = IndexEntry::parse_urn(node_urn) {
                if p != downstream_project && !external_candidates.contains(&node_urn.to_string()) {
                    external_candidates.push(node_urn.to_string());
                }
            }
        }
    }

    // Also inspect declared dependencies from downstream entry metadata
    if let Ok((_, downstream_entry)) = federation.resolve_urn(downstream_urn).await {
        if let Some(deps) = downstream_entry
            .metadata
            .get("dependencies")
            .and_then(|d| d.as_array())
        {
            for dep in deps {
                if let Some(dep_str) = dep.as_str() {
                    let trimmed = dep_str.trim();
                    if trimmed.starts_with("urn:baoclaw:") && !visited.contains(trimmed) {
                        if let Ok((_, p, _)) = IndexEntry::parse_urn(trimmed) {
                            if p != downstream_project
                                && !external_candidates.contains(&trimmed.to_string())
                            {
                                external_candidates.push(trimmed.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    for candidate_urn in external_candidates {
        if !visited.insert(candidate_urn.clone()) {
            continue;
        }

        let Ok((_, upstream_project, _)) = IndexEntry::parse_urn(&candidate_urn) else {
            continue;
        };

        if let Ok((upstream_store, _)) = federation.resolve_urn(&candidate_urn).await {
            if let Ok(upstream_why) = upstream_store.why_local(&candidate_urn, at).await {
                let note = format!(
                    "Cross-project dependency linked: [{}] -> [{}] (upstream root cause: {})",
                    upstream_project,
                    downstream_project,
                    upstream_why.root_cause.as_deref().unwrap_or("none")
                );
                explanation.notes.push(note);

                if !upstream_why.chain.is_empty() {
                    for step in upstream_why.chain {
                        explanation.chain.push(CausalStep {
                            seq: step.seq,
                            node: step.node,
                            relation: step.relation,
                            description: format!("[{}] {}", upstream_project, step.description),
                            causation_id: step.causation_id,
                        });
                    }
                }

                if let Some(upstream_root) = upstream_why.root_cause {
                    explanation.root_cause =
                        Some(format!("[{}] {}", upstream_project, upstream_root));
                    explanation.root_seq = upstream_why.root_seq;
                    explanation.root_causation_id = upstream_why.root_causation_id;
                }
            }
        }
    }

    Ok(explanation)
}

/// Helper struct for cross-project causality lineage operations.
pub struct CrossProjectLineage;

impl CrossProjectLineage {
    /// Stitch upstream cross-project causality steps into a downstream `WhyExplanation`.
    pub async fn stitch_why(
        federation: &FederatedCatalog,
        downstream_urn: &str,
        explanation: WhyExplanation,
        at: Option<&str>,
    ) -> Result<WhyExplanation, CatalogError> {
        stitch_cross_project_why(federation, downstream_urn, explanation, at).await
    }
}

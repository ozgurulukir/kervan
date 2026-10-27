//! In-memory dependency graph over [`petgraph::stable_graph::StableDiGraph`].
//!
//! Tracks directed dependencies between catalog entries using [`InputRef`]s,
//! provides downstream invalidation closure traversal, and rejects cycles fast.
//! Incorporates Salsa-inspired early cutoff to halt cascading invalidation when
//! recomputed hashes match.

use petgraph::algo::has_path_connecting;
use petgraph::stable_graph::{NodeIndex, StableDiGraph};
use petgraph::visit::{Dfs, EdgeRef};
use std::collections::HashMap;

use crate::engine::catalog::events::InputRef;
use crate::engine::catalog::CatalogError;

/// Directed dependency graph tracking catalog asset lineage.
///
/// Directed edges point from upstream input (`source`) to downstream dependent (`target`).
#[derive(Clone, Debug, Default)]
pub struct DependencyGraph {
    /// Graph where node weight is URN, and directed edges go from upstream -> downstream.
    graph: StableDiGraph<String, ()>,
    /// Lookup from URN to stable graph node index.
    urn_to_node: HashMap<String, NodeIndex>,
    /// Lookup from URN to known content hash for early-cutoff comparisons.
    content_hashes: HashMap<String, String>,
}

impl DependencyGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of nodes (entries) tracked in the graph.
    pub fn node_count(&self) -> usize {
        self.graph.node_count()
    }

    /// Number of dependency edges tracked in the graph.
    pub fn edge_count(&self) -> usize {
        self.graph.edge_count()
    }

    /// Get or insert a node index for a URN.
    pub fn get_or_insert_node(&mut self, urn: &str) -> NodeIndex {
        if let Some(&idx) = self.urn_to_node.get(urn) {
            idx
        } else {
            let idx = self.graph.add_node(urn.to_string());
            self.urn_to_node.insert(urn.to_string(), idx);
            idx
        }
    }

    /// Record an entry and update its incoming dependencies from [`InputRef`]s.
    ///
    /// Validates that adding these dependencies will not introduce cycles.
    /// If a cycle is detected, returns [`CatalogError::DependencyCycle`] and leaves
    /// the graph unchanged.
    pub fn update_entry(
        &mut self,
        urn: &str,
        content_hash: &str,
        inputs: &[InputRef],
    ) -> Result<(), CatalogError> {
        let target_idx = self.get_or_insert_node(urn);

        // Pre-validate cycle detection for all proposed edges before mutating
        let mut seen_inputs = std::collections::HashSet::new();
        for input in inputs {
            if !seen_inputs.insert(&input.urn) {
                continue;
            }
            if input.urn == urn {
                return Err(CatalogError::DependencyCycle(format!(
                    "Cannot add self-dependency for URN '{}'. To fix, remove the self-reference.",
                    urn
                )));
            }
            if let Some(&source_idx) = self.urn_to_node.get(&input.urn) {
                // If there is already a path from target to source, adding source -> target creates a cycle
                if has_path_connecting(&self.graph, target_idx, source_idx, None) {
                    return Err(CatalogError::DependencyCycle(format!(
                        "Cannot add dependency from '{}' to '{}' because it creates a cycle. To fix, resolve circular reference.",
                        input.urn, urn
                    )));
                }
            }
        }

        // Remove old incoming edges to target_idx
        let incoming_edges: Vec<_> = self
            .graph
            .edges_directed(target_idx, petgraph::Direction::Incoming)
            .map(|e| e.id())
            .collect();
        for edge_id in incoming_edges {
            self.graph.remove_edge(edge_id);
        }

        // Add verified new incoming edges: upstream (source) -> downstream (target)
        let mut seen_added = std::collections::HashSet::new();
        for input in inputs {
            if !seen_added.insert(&input.urn) {
                continue;
            }
            let source_idx = self.get_or_insert_node(&input.urn);
            self.graph.add_edge(source_idx, target_idx, ());
        }

        self.content_hashes
            .insert(urn.to_string(), content_hash.to_string());
        Ok(())
    }

    /// Remove a node and all its connected edges from the graph.
    pub fn remove_entry(&mut self, urn: &str) -> bool {
        if let Some(idx) = self.urn_to_node.remove(urn) {
            self.content_hashes.remove(urn);
            self.graph.remove_node(idx);
            true
        } else {
            false
        }
    }

    /// Retrieve the known content hash for a URN.
    pub fn get_content_hash(&self, urn: &str) -> Option<&str> {
        self.content_hashes.get(urn).map(|s| s.as_str())
    }

    /// Update the known content hash for a URN.
    pub fn set_content_hash(&mut self, urn: &str, content_hash: &str) {
        self.get_or_insert_node(urn);
        self.content_hashes
            .insert(urn.to_string(), content_hash.to_string());
    }

    /// Salsa-inspired early cutoff: check if new content hash equals previous recorded hash.
    ///
    /// If identical, returns `true`, signaling that downstream invalidation should be cut off.
    pub fn should_early_cutoff(&self, urn: &str, new_content_hash: &str) -> bool {
        if let Some(existing) = self.content_hashes.get(urn) {
            existing == new_content_hash
        } else {
            false
        }
    }

    /// Compute the transitive downstream closure of dependents for a given URN.
    ///
    /// Returns all URNs that directly or indirectly depend on `urn`, excluding `urn` itself.
    pub fn downstream_closure(&self, urn: &str) -> Vec<String> {
        let Some(&start_idx) = self.urn_to_node.get(urn) else {
            return Vec::new();
        };

        let mut dfs = Dfs::new(&self.graph, start_idx);
        let mut dependents = Vec::new();

        while let Some(visited_idx) = dfs.next(&self.graph) {
            if visited_idx != start_idx {
                if let Some(dep_urn) = self.graph.node_weight(visited_idx) {
                    dependents.push(dep_urn.clone());
                }
            }
        }

        dependents
    }

    /// Direct dependents of a URN (1 hop downstream).
    pub fn direct_dependents(&self, urn: &str) -> Vec<String> {
        let Some(&idx) = self.urn_to_node.get(urn) else {
            return Vec::new();
        };

        self.graph
            .neighbors_directed(idx, petgraph::Direction::Outgoing)
            .filter_map(|neighbor| self.graph.node_weight(neighbor).cloned())
            .collect()
    }

    /// Direct dependencies of a URN (1 hop upstream).
    pub fn direct_dependencies(&self, urn: &str) -> Vec<String> {
        let Some(&idx) = self.urn_to_node.get(urn) else {
            return Vec::new();
        };

        self.graph
            .neighbors_directed(idx, petgraph::Direction::Incoming)
            .filter_map(|neighbor| self.graph.node_weight(neighbor).cloned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_diamond_graph_closure() {
        let mut g = DependencyGraph::new();
        // A -> B -> D
        // A -> C -> D
        let urn_a = "urn:a";
        let urn_b = "urn:b";
        let urn_c = "urn:c";
        let urn_d = "urn:d";

        g.update_entry(urn_a, "hash_a", &[]).unwrap();
        g.update_entry(
            urn_b,
            "hash_b",
            &[InputRef {
                urn: urn_a.to_string(),
                version: 1,
                content_hash: "hash_a".to_string(),
            }],
        )
        .unwrap();
        g.update_entry(
            urn_c,
            "hash_c",
            &[InputRef {
                urn: urn_a.to_string(),
                version: 1,
                content_hash: "hash_a".to_string(),
            }],
        )
        .unwrap();
        g.update_entry(
            urn_d,
            "hash_d",
            &[
                InputRef {
                    urn: urn_b.to_string(),
                    version: 1,
                    content_hash: "hash_b".to_string(),
                },
                InputRef {
                    urn: urn_c.to_string(),
                    version: 1,
                    content_hash: "hash_c".to_string(),
                },
            ],
        )
        .unwrap();

        let closure_a: HashSet<_> = g.downstream_closure(urn_a).into_iter().collect();
        assert_eq!(closure_a.len(), 3);
        assert!(closure_a.contains(urn_b));
        assert!(closure_a.contains(urn_c));
        assert!(closure_a.contains(urn_d));

        let closure_b = g.downstream_closure(urn_b);
        assert_eq!(closure_b, vec![urn_d.to_string()]);
    }

    #[test]
    fn test_cycle_rejection() {
        let mut g = DependencyGraph::new();
        let urn_a = "urn:a";
        let urn_b = "urn:b";
        let urn_c = "urn:c";

        g.update_entry(urn_a, "hash_a", &[]).unwrap();
        // A -> B
        g.update_entry(
            urn_b,
            "hash_b",
            &[InputRef {
                urn: urn_a.to_string(),
                version: 1,
                content_hash: "hash_a".to_string(),
            }],
        )
        .unwrap();
        // B -> C
        g.update_entry(
            urn_c,
            "hash_c",
            &[InputRef {
                urn: urn_b.to_string(),
                version: 1,
                content_hash: "hash_b".to_string(),
            }],
        )
        .unwrap();

        // Attempt C -> A (would make cycle A -> B -> C -> A)
        let res = g.update_entry(
            urn_a,
            "hash_a",
            &[InputRef {
                urn: urn_c.to_string(),
                version: 1,
                content_hash: "hash_c".to_string(),
            }],
        );

        assert!(res.is_err());
        match res.unwrap_err() {
            CatalogError::DependencyCycle(msg) => {
                assert!(msg.contains("creates a cycle"));
            }
            other => panic!("Expected DependencyCycle, got {:?}", other),
        }

        // Graph remains unchanged and cycle was rejected
        assert_eq!(g.edge_count(), 2);
    }

    #[test]
    fn test_self_cycle_rejection() {
        let mut g = DependencyGraph::new();
        let res = g.update_entry(
            "urn:self",
            "hash",
            &[InputRef {
                urn: "urn:self".to_string(),
                version: 1,
                content_hash: "hash".to_string(),
            }],
        );
        assert!(matches!(res, Err(CatalogError::DependencyCycle(_))));
    }

    #[test]
    fn test_early_cutoff() {
        let mut g = DependencyGraph::new();
        let urn = "urn:doc";
        g.set_content_hash(urn, "sha256:abc123");

        // Identical hash triggers early cutoff
        assert!(g.should_early_cutoff(urn, "sha256:abc123"));

        // Modified hash does not trigger early cutoff
        assert!(!g.should_early_cutoff(urn, "sha256:xyz789"));
    }

    #[test]
    fn test_node_removal_preserves_stable_indices() {
        let mut g = DependencyGraph::new();
        g.update_entry("urn:1", "h1", &[]).unwrap();
        g.update_entry("urn:2", "h2", &[]).unwrap();
        g.update_entry("urn:3", "h3", &[]).unwrap();

        assert_eq!(g.node_count(), 3);
        assert!(g.remove_entry("urn:2"));
        assert_eq!(g.node_count(), 2);
        assert!(!g.remove_entry("urn:2"));

        assert_eq!(g.get_content_hash("urn:1"), Some("h1"));
        assert_eq!(g.get_content_hash("urn:2"), None);
        assert_eq!(g.get_content_hash("urn:3"), Some("h3"));
    }

    #[test]
    fn test_duplicate_inputs_ignored() {
        let mut g = DependencyGraph::new();
        g.update_entry("urn:upstream", "h1", &[]).unwrap();
        let inputs = vec![
            InputRef {
                urn: "urn:upstream".to_string(),
                version: 1,
                content_hash: "h1".to_string(),
            },
            InputRef {
                urn: "urn:upstream".to_string(),
                version: 1,
                content_hash: "h1".to_string(),
            },
        ];
        g.update_entry("urn:downstream", "h2", &inputs).unwrap();
        assert_eq!(g.edge_count(), 1);
    }
}

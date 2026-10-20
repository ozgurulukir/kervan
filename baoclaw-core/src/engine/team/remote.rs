// Remote Task Dispatcher & Capability Matching for Multi-Host Teams (Plan 23D/23E)
//
// Invariants:
// 1. Matches team sub-agent DAG tasks to mesh nodes based on node_affinity and capability tags.
// 2. Confines remote tasks to ephemeral worktrees on the executing host.
// 3. Fails loudly with actionable RemoteDispatchError if requested affinity or capabilities cannot be satisfied.
//    Silent fallback to local execution is strictly prohibited; fallback is allowed only with explicit opt-in (fallback_local: true).
// 4. Tasks without remote affinity or specialized capabilities execute locally.

use super::scheduler::DagNode;
use super::types::SubAgent;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Error, Debug, PartialEq, Eq)]
pub enum RemoteDispatchError {
    #[error("No mesh peer found matching required capabilities: {0:?}")]
    NoMatchingPeer(Vec<String>),
    #[error("Node affinity '{0}' could not be resolved among connected mesh peers")]
    AffinityNotFound(String),
    #[error("Remote execution failed on node '{node_urn}': {reason}")]
    ExecutionFailed { node_urn: String, reason: String },
}

/// Description of an available mesh node and its advertised hardware/toolchain capabilities.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteNodeCapability {
    pub node_id: String,
    pub node_urn: String,
    pub alias: String,
    pub capabilities: Vec<String>,
    pub is_reachable: bool,
    #[serde(default)]
    pub trust_tier: Option<crate::mesh::TrustTier>,
    /// Project slugs this peer's pinned record allows (from `MeshPeer`),
    /// consumed by the tenant gate on peer-driven catalog writes. Empty
    /// (or a missing tier) fails closed — `allows_project` returns false.
    #[serde(default)]
    pub allowed_projects: Vec<String>,
}

impl RemoteNodeCapability {
    /// Creates a new capability profile for a node.
    pub fn new(
        node_id: impl Into<String>,
        node_urn: impl Into<String>,
        alias: impl Into<String>,
        capabilities: Vec<String>,
    ) -> Self {
        Self {
            node_id: node_id.into(),
            node_urn: node_urn.into(),
            alias: alias.into(),
            capabilities,
            is_reachable: true,
            trust_tier: Some(crate::mesh::TrustTier::Worker),
            allowed_projects: Vec::new(),
        }
    }

    /// Sets the reachability status of this node.
    pub fn with_reachable(mut self, is_reachable: bool) -> Self {
        self.is_reachable = is_reachable;
        self
    }

    /// Sets the trust tier of this node.
    pub fn with_trust_tier(mut self, tier: crate::mesh::TrustTier) -> Self {
        self.trust_tier = Some(tier);
        self
    }

    /// Sets the allowed-project list copied from the peer's pinned record.
    pub fn with_allowed_projects(mut self, allowed_projects: Vec<String>) -> Self {
        self.allowed_projects = allowed_projects;
        self
    }

    /// Tenant gate for peer-driven catalog writes. Deliberately stricter
    /// than `MeshPeer::allows_project` (which excludes only `Untrusted`):
    /// writing requires Worker or above, `*` grants every project,
    /// otherwise case-insensitive membership. An unknown tier or empty
    /// list fails closed.
    pub fn allows_project(&self, project: &str) -> bool {
        if !matches!(
            self.trust_tier,
            Some(
                crate::mesh::TrustTier::Worker
                    | crate::mesh::TrustTier::Director
                    | crate::mesh::TrustTier::Admin
            )
        ) {
            return false;
        }
        if self.allowed_projects.iter().any(|p| p == "*") {
            return true;
        }
        self.allowed_projects
            .iter()
            .any(|p| p.eq_ignore_ascii_case(project))
    }

    /// Checks if this node satisfies all required capability tags.
    pub fn satisfies_capabilities(&self, required: &[String]) -> bool {
        required.iter().all(|req| {
            self.capabilities
                .iter()
                .any(|cap| cap.eq_ignore_ascii_case(req))
        })
    }
}

/// Matcher selecting the best execution host for a DAG task or sub-agent.
pub struct RemoteNodeSelector;

impl RemoteNodeSelector {
    /// Evaluates a `DagNode` against a pool of available nodes and selects the optimal match.
    pub fn select_node_for_dag_node<'a>(
        node: &DagNode,
        available: &'a [RemoteNodeCapability],
    ) -> Result<Option<&'a RemoteNodeCapability>, RemoteDispatchError> {
        // 1. Explicit node affinity takes top precedence
        if let Some(ref affinity) = node.node_affinity {
            let matched_candidate = available.iter().find(|n| {
                n.alias.eq_ignore_ascii_case(affinity)
                    || n.node_urn == *affinity
                    || n.node_id == *affinity
            });

            match matched_candidate {
                Some(peer) => {
                    // Check trust tier: Untrusted or Observer nodes cannot execute sub-agent
                    // tasks, and an unknown tier fails closed.
                    match peer.trust_tier {
                        Some(crate::mesh::TrustTier::Untrusted)
                        | Some(crate::mesh::TrustTier::Observer) => {
                            return Err(RemoteDispatchError::ExecutionFailed {
                                node_urn: peer.node_urn.clone(),
                                reason: format!(
                                    "Node '{}' ({}) has trust tier '{}' which is not authorized to execute tasks. Only worker/director/admin nodes are permitted.",
                                    peer.alias, peer.node_urn, peer.trust_tier.unwrap()
                                ),
                            });
                        }
                        None => {
                            return Err(RemoteDispatchError::ExecutionFailed {
                                node_urn: peer.node_urn.clone(),
                                reason: format!(
                                    "Node '{}' ({}) has an unknown trust tier; refusing to dispatch tasks (fail-closed). Pair the peer with an explicit trust tier to enable dispatch.",
                                    peer.alias, peer.node_urn
                                ),
                            });
                        }
                        Some(_) => {}
                    }

                    // Check reachability: disconnected nodes must fail loudly
                    if !peer.is_reachable {
                        return Err(RemoteDispatchError::ExecutionFailed {
                            node_urn: peer.node_urn.clone(),
                            reason: format!(
                                "Node '{}' ({}) is currently disconnected or unreachable across the fleet mesh",
                                peer.alias, peer.node_urn
                            ),
                        });
                    }

                    if !node.required_capabilities.is_empty()
                        && !peer.satisfies_capabilities(&node.required_capabilities)
                    {
                        return Err(RemoteDispatchError::NoMatchingPeer(
                            node.required_capabilities.clone(),
                        ));
                    }
                    return Ok(Some(peer));
                }
                None => return Err(RemoteDispatchError::AffinityNotFound(affinity.clone())),
            }
        }

        // 2. Match by required capabilities if any are specified
        if !node.required_capabilities.is_empty() {
            let matched = available.iter().find(|n| {
                // Fail closed: only explicitly authorized tiers may execute, and an
                // unknown tier is never authorized.
                let tier_authorized = matches!(
                    n.trust_tier,
                    Some(crate::mesh::TrustTier::Worker)
                        | Some(crate::mesh::TrustTier::Director)
                        | Some(crate::mesh::TrustTier::Admin)
                );
                tier_authorized
                    && n.is_reachable
                    && n.satisfies_capabilities(&node.required_capabilities)
            });

            match matched {
                Some(peer) => return Ok(Some(peer)),
                None => {
                    return Err(RemoteDispatchError::NoMatchingPeer(
                        node.required_capabilities.clone(),
                    ))
                }
            }
        }

        // 3. No remote affinity or special capabilities requested -> runs locally
        Ok(None)
    }

    /// Evaluates a `SubAgent` against available nodes.
    pub fn select_node_for_agent<'a>(
        agent: &SubAgent,
        available: &'a [RemoteNodeCapability],
    ) -> Result<Option<&'a RemoteNodeCapability>, RemoteDispatchError> {
        let dag_node = DagNode::from(agent.clone());
        Self::select_node_for_dag_node(&dag_node, available)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_remote_node_selector_affinity_matching() {
        let nodes = vec![
            RemoteNodeCapability::new(
                "node-01",
                "urn:baoclaw:node:node-01",
                "gpu-server",
                vec!["cuda".to_string(), "gpu".to_string(), "cargo".to_string()],
            ),
            RemoteNodeCapability::new(
                "node-02",
                "urn:baoclaw:node:node-02",
                "build-box",
                vec!["cargo".to_string(), "docker".to_string()],
            ),
        ];

        // 1. Match by alias affinity
        let agent_alias =
            SubAgent::new("task-cuda", "Run CUDA bench").with_node_affinity("gpu-server");
        let matched = RemoteNodeSelector::select_node_for_agent(&agent_alias, &nodes).unwrap();
        assert_eq!(matched.unwrap().alias, "gpu-server");

        // 2. Match by capability tags
        let agent_caps = SubAgent::new("task-docker", "Run containers")
            .with_required_capabilities(vec!["docker".to_string()]);
        let matched_caps = RemoteNodeSelector::select_node_for_agent(&agent_caps, &nodes).unwrap();
        assert_eq!(matched_caps.unwrap().alias, "build-box");

        // 3. Fallback to local when no affinity or special capabilities requested
        let agent_local = SubAgent::new("task-local", "Write markdown summary");
        let matched_local =
            RemoteNodeSelector::select_node_for_agent(&agent_local, &nodes).unwrap();
        assert!(matched_local.is_none());

        // 4. Error on non-existent affinity
        let agent_missing =
            SubAgent::new("task-lost", "Run something").with_node_affinity("non-existent-box");
        let err = RemoteNodeSelector::select_node_for_agent(&agent_missing, &nodes);
        assert!(matches!(err, Err(RemoteDispatchError::AffinityNotFound(_))));

        // 5. Loud error on unreachable node
        let unreachable_nodes = vec![RemoteNodeCapability::new(
            "node-offline",
            "urn:baoclaw:node:node-offline",
            "laptop-wsl",
            vec!["rust".to_string()],
        )
        .with_reachable(false)];
        let agent_unreachable =
            SubAgent::new("task-offline", "Run offline").with_node_affinity("laptop-wsl");
        let err_unreachable =
            RemoteNodeSelector::select_node_for_agent(&agent_unreachable, &unreachable_nodes);
        assert!(
            matches!(err_unreachable, Err(RemoteDispatchError::ExecutionFailed { ref reason, .. }) if reason.contains("unreachable"))
        );

        // 6. Loud error on untrusted peer
        let untrusted_nodes = vec![RemoteNodeCapability::new(
            "node-blocked",
            "urn:baoclaw:node:node-blocked",
            "malicious-box",
            vec!["rust".to_string()],
        )
        .with_trust_tier(crate::mesh::TrustTier::Untrusted)];
        let agent_untrusted =
            SubAgent::new("task-bad", "Run bad").with_node_affinity("malicious-box");
        let err_untrusted =
            RemoteNodeSelector::select_node_for_agent(&agent_untrusted, &untrusted_nodes);
        assert!(
            matches!(err_untrusted, Err(RemoteDispatchError::ExecutionFailed { ref reason, .. }) if reason.contains("not authorized"))
        );

        // 7. Unknown trust tier fails closed (affinity path)
        let mut unknown_tier_peer = RemoteNodeCapability::new(
            "node-hazy",
            "urn:baoclaw:node:node-hazy",
            "hazy-box",
            vec!["rust".to_string()],
        );
        unknown_tier_peer.trust_tier = None;
        let agent_hazy = SubAgent::new("task-hazy", "Run hazy").with_node_affinity("hazy-box");
        let hazy_pool = vec![unknown_tier_peer];
        let err_hazy = RemoteNodeSelector::select_node_for_agent(&agent_hazy, &hazy_pool);
        assert!(
            matches!(err_hazy, Err(RemoteDispatchError::ExecutionFailed { ref reason, .. }) if reason.contains("unknown trust tier"))
        );

        // 8. Unknown trust tier is excluded from capability matching (fail-closed)
        let mut unknown_tier_cap = RemoteNodeCapability::new(
            "node-hazy",
            "urn:baoclaw:node:node-hazy",
            "hazy-box",
            vec!["rust".to_string()],
        );
        unknown_tier_cap.trust_tier = None;
        let agent_caps = SubAgent::new("task-caps", "Run caps")
            .with_required_capabilities(vec!["rust".to_string()]);
        let cap_pool = vec![unknown_tier_cap];
        let err_caps = RemoteNodeSelector::select_node_for_agent(&agent_caps, &cap_pool);
        assert!(matches!(
            err_caps,
            Err(RemoteDispatchError::NoMatchingPeer(_))
        ));
    }
}

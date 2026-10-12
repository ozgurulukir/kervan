// Remote Task Dispatcher & Capability Matching for Multi-Host Teams (Plan 23D)
//
// Invariants:
// 1. Matches team sub-agent DAG tasks to mesh nodes based on node_affinity and capability tags.
// 2. Confines remote tasks to ephemeral worktrees on the executing host.
// 3. Fallbacks to local execution when no remote affinity or specialized capabilities are requested.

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
        }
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
            let matched = available.iter().find(|n| {
                n.is_reachable
                    && (n.alias.eq_ignore_ascii_case(affinity)
                        || n.node_urn == *affinity
                        || n.node_id == *affinity)
            });

            match matched {
                Some(peer) => {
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
            let matched = available
                .iter()
                .find(|n| n.is_reachable && n.satisfies_capabilities(&node.required_capabilities));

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
    }
}

//! DAG Scheduler for Sub-Agent Teams.
//!
//! This module provides topological sorting and dependency resolution for DAG-based
//! team execution. It supports parallel execution of independent nodes while
//! respecting dependency ordering.
//!
//! # Architecture
//!
//! - `DagScheduler` - Main scheduler that manages DAG execution
//! - `DagNode` - A node in the DAG with dependencies and execution state
//! - `ExecutionWave` - A set of nodes that can execute in parallel
//!
//! # Example
//!
//! ```rust,ignore
//! use kervan_core::engine::team::scheduler::{DagScheduler, DagNode};
//!
//! // Create a DAG
//! let mut scheduler = DagScheduler::new();
//!
//! // Add nodes with dependencies
//! scheduler.add_node(DagNode::new("a", "Task A"));
//! scheduler.add_node(DagNode::new("b", "Task B").with_dependency("a"));
//! scheduler.add_node(DagNode::new("c", "Task C").with_dependency("a"));
//! scheduler.add_node(DagNode::new("d", "Task D").with_dependencies(&["b", "c"]));
//!
//! // Build internal structures and validate DAG
//! scheduler.build()?;
//!
//! // Get execution order (topological sort)
//! let order = scheduler.topological_sort()?;
//!
//! // Get execution waves (nodes that can run in parallel)
//! let waves = scheduler.execution_waves()?;
//!
//! // Execute ready nodes in parallel with max parallelism limit
//! let ready = scheduler.get_ready_nodes(&completed, 3);
//! ```

use petgraph::algo::{has_path_connecting, is_cyclic_directed};
use petgraph::stable_graph::{NodeIndex, StableDiGraph};
use petgraph::visit::{EdgeRef, IntoEdgeReferences};
use petgraph::Direction;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use super::types::{AgentTeam, SubAgent, SubAgentStatus};

/// Error type for DAG scheduler operations.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SchedulerError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

impl std::fmt::Display for SchedulerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(ref node_id) = self.node_id {
            write!(f, "[{}] {}: {}", self.code, node_id, self.message)
        } else {
            write!(f, "[{}]: {}", self.code, self.message)
        }
    }
}

impl std::error::Error for SchedulerError {}

/// Status of a DAG node.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum NodeStatus {
    /// Node is waiting for dependencies.
    #[default]
    Pending,
    /// Node is ready to execute (all dependencies satisfied).
    Ready,
    /// Node is currently executing.
    Running,
    /// Node completed successfully.
    Completed,
    /// Node execution failed.
    Failed,
    /// Node was skipped (dependency failed).
    Skipped,
}

impl std::fmt::Display for NodeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Ready => write!(f, "ready"),
            Self::Running => write!(f, "running"),
            Self::Completed => write!(f, "completed"),
            Self::Failed => write!(f, "failed"),
            Self::Skipped => write!(f, "skipped"),
        }
    }
}

impl From<SubAgentStatus> for NodeStatus {
    fn from(status: SubAgentStatus) -> Self {
        match status {
            SubAgentStatus::Pending => NodeStatus::Pending,
            SubAgentStatus::Running => NodeStatus::Running,
            SubAgentStatus::Completed => NodeStatus::Completed,
            SubAgentStatus::Failed => NodeStatus::Failed,
            SubAgentStatus::Skipped => NodeStatus::Skipped,
        }
    }
}

impl From<NodeStatus> for SubAgentStatus {
    fn from(status: NodeStatus) -> Self {
        match status {
            NodeStatus::Pending => SubAgentStatus::Pending,
            NodeStatus::Ready => SubAgentStatus::Pending,
            NodeStatus::Running => SubAgentStatus::Running,
            NodeStatus::Completed => SubAgentStatus::Completed,
            NodeStatus::Failed => SubAgentStatus::Failed,
            NodeStatus::Skipped => SubAgentStatus::Skipped,
        }
    }
}

/// A node in the DAG.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DagNode {
    /// Unique identifier for this node.
    pub id: String,

    /// Human-readable name or description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// The task prompt for this node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,

    /// Dependencies (IDs of nodes this node depends on).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,

    /// Current status of this node.
    #[serde(default)]
    pub status: NodeStatus,

    /// Priority (higher values execute first when multiple nodes are ready).
    #[serde(default)]
    pub priority: i32,

    /// Maximum parallel instances allowed for this node type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_parallel: Option<usize>,

    /// Additional metadata.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub metadata: HashMap<String, String>,

    /// Dedicated git worktree path if running isolated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,

    /// Ephemeral git branch name associated with this node's worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,

    /// Target node affinity for distributed fleet dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_affinity: Option<String>,

    /// Specific capability tags required on the executing node.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_capabilities: Vec<String>,
}

impl DagNode {
    /// Create a new DAG node with the given ID.
    pub fn new(id: impl Into<String>, prompt: impl Into<String>) -> Self {
        let id = id.into();
        let prompt = prompt.into();
        Self {
            id: id.clone(),
            name: Some(id),
            prompt: Some(prompt),
            dependencies: Vec::new(),
            status: NodeStatus::default(),
            priority: 0,
            max_parallel: None,
            metadata: HashMap::new(),
            worktree_path: None,
            worktree_branch: None,
            node_affinity: None,
            required_capabilities: Vec::new(),
        }
    }

    /// Sets target node affinity.
    pub fn with_node_affinity(mut self, node_affinity: impl Into<String>) -> Self {
        self.node_affinity = Some(node_affinity.into());
        self
    }

    /// Sets required capability tags.
    pub fn with_required_capabilities(mut self, caps: Vec<String>) -> Self {
        self.required_capabilities = caps;
        self
    }

    /// Set the name for this node.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Add a single dependency.
    pub fn with_dependency(mut self, dep_id: impl Into<String>) -> Self {
        self.dependencies.push(dep_id.into());
        self
    }

    /// Add multiple dependencies.
    pub fn with_dependencies(mut self, dep_ids: &[&str]) -> Self {
        self.dependencies
            .extend(dep_ids.iter().map(|s| s.to_string()));
        self
    }

    /// Set the priority.
    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// Set max parallel instances.
    pub fn with_max_parallel(mut self, max: usize) -> Self {
        self.max_parallel = Some(max);
        self
    }

    /// Check if this node is ready (all dependencies are in the completed set).
    ///
    /// Accepts both `Pending` and `Ready` so this predicate agrees with
    /// `can_schedule`. A node that some caller promoted to `Ready` must not
    /// become invisible to the only scheduler loop (issue #451 finding 3).
    pub fn is_ready(&self, completed: &HashSet<&str>) -> bool {
        matches!(self.status, NodeStatus::Pending | NodeStatus::Ready)
            && self
                .dependencies
                .iter()
                .all(|dep| completed.contains(dep.as_str()))
    }

    /// Check if this node can be scheduled (pending or ready status).
    pub fn can_schedule(&self) -> bool {
        matches!(self.status, NodeStatus::Pending | NodeStatus::Ready)
    }
}

impl From<SubAgent> for DagNode {
    fn from(agent: SubAgent) -> Self {
        Self {
            id: agent.id,
            name: Some(agent.name),
            prompt: Some(agent.prompt),
            dependencies: agent.dependencies,
            status: NodeStatus::from(agent.status),
            priority: agent
                .metadata
                .get("priority")
                .and_then(|p| p.parse().ok())
                .unwrap_or(0),
            max_parallel: None,
            metadata: agent.metadata,
            worktree_path: agent.worktree_path,
            worktree_branch: agent.worktree_branch,
            node_affinity: agent.node_affinity,
            required_capabilities: agent.required_capabilities,
        }
    }
}

/// A wave of nodes that can execute in parallel.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecutionWave {
    /// Wave number (0 = first wave).
    pub wave: usize,

    /// Nodes in this wave.
    pub nodes: Vec<String>,

    /// Whether this wave can be executed in parallel.
    pub parallel: bool,
}

impl ExecutionWave {
    /// Create a new execution wave.
    pub fn new(wave: usize, nodes: Vec<String>, parallel: bool) -> Self {
        Self {
            wave,
            nodes,
            parallel,
        }
    }
}

/// Directed dependency edge in the execution DAG.
///
/// Directed edge points from upstream dependency (`source`) to downstream dependent (`target`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DependencyEdge;

/// Priority queue item for deterministic Kahn's topological sort.
#[derive(PartialEq, Eq)]
struct PriorityItem {
    priority: i32,
    id: String,
    idx: NodeIndex,
}

impl Ord for PriorityItem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // High priority first -> self.priority.cmp(&other.priority)
        // Alphabetical id first -> other.id.cmp(&self.id) (since max-heap pops largest first)
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.id.cmp(&self.id))
    }
}

impl PartialOrd for PriorityItem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// DAG scheduler for managing dependency-based execution backed by petgraph `StableDiGraph`.
#[derive(Clone, Debug)]
pub struct DagScheduler {
    /// Graph where node weight is `DagNode` and directed edges go from upstream dependency -> downstream dependent.
    graph: StableDiGraph<DagNode, DependencyEdge>,

    /// Node ID to petgraph NodeIndex lookup.
    id_to_index: HashMap<String, NodeIndex>,

    /// Maximum parallelism (max nodes that can run concurrently).
    max_parallelism: usize,
}

#[derive(Serialize, Deserialize)]
struct DagSchedulerSerde {
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    nodes: HashMap<String, DagNode>,
    #[serde(default = "default_max_parallelism")]
    max_parallelism: usize,
}

impl Serialize for DagScheduler {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut nodes = HashMap::new();
        for node in self.graph.node_weights() {
            nodes.insert(node.id.clone(), node.clone());
        }
        let data = DagSchedulerSerde {
            nodes,
            max_parallelism: self.max_parallelism,
        };
        data.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DagScheduler {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let data = DagSchedulerSerde::deserialize(deserializer)?;
        let mut scheduler = DagScheduler::with_max_parallelism(data.max_parallelism);
        for (_, node) in data.nodes {
            scheduler.add_node(node).map_err(serde::de::Error::custom)?;
        }
        let _ = scheduler.build();
        Ok(scheduler)
    }
}

fn default_max_parallelism() -> usize {
    10
}

impl Default for DagScheduler {
    fn default() -> Self {
        Self {
            graph: StableDiGraph::new(),
            id_to_index: HashMap::new(),
            max_parallelism: default_max_parallelism(),
        }
    }
}

impl DagScheduler {
    /// Create a new empty DAG scheduler.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a new scheduler with max parallelism.
    pub fn with_max_parallelism(max: usize) -> Self {
        Self {
            max_parallelism: if max == 0 {
                default_max_parallelism()
            } else {
                max
            },
            ..Self::default()
        }
    }

    /// Set max parallelism.
    pub fn set_max_parallelism(&mut self, max: usize) {
        self.max_parallelism = if max == 0 {
            default_max_parallelism()
        } else {
            max
        };
    }

    /// Get max parallelism.
    pub fn max_parallelism(&self) -> usize {
        self.max_parallelism
    }

    /// Build a scheduler from an AgentTeam.
    pub fn from_team(team: &AgentTeam) -> Result<Self, SchedulerError> {
        let mut scheduler = Self::new();

        for agent in &team.agents {
            scheduler.add_node(DagNode::from(agent.clone()))?;
        }

        scheduler.build()?;
        Ok(scheduler)
    }

    /// Add a node to the DAG.
    pub fn add_node(&mut self, node: DagNode) -> Result<(), SchedulerError> {
        let id = node.id.clone();

        // Check for duplicate
        if self.id_to_index.contains_key(&id) {
            return Err(SchedulerError {
                code: "duplicate_node".to_string(),
                message: format!("Node '{}' already exists", id),
                node_id: Some(id),
            });
        }

        let idx = self.graph.add_node(node);
        self.id_to_index.insert(id, idx);
        Ok(())
    }

    /// Remove a node from the DAG.
    pub fn remove_node(&mut self, id: &str) -> Option<DagNode> {
        let idx = self.id_to_index.remove(id)?;
        let removed_node = self.graph.remove_node(idx)?;

        // Clean up references to the removed node from other nodes' dependency lists
        for node in self.graph.node_weights_mut() {
            node.dependencies.retain(|dep| dep != id);
        }

        Some(removed_node)
    }

    /// Get a node by ID.
    pub fn get_node(&self, id: &str) -> Option<&DagNode> {
        self.id_to_index
            .get(id)
            .and_then(|&idx| self.graph.node_weight(idx))
    }

    /// Get a mutable node by ID.
    pub fn get_node_mut(&mut self, id: &str) -> Option<&mut DagNode> {
        self.id_to_index
            .get(id)
            .copied()
            .and_then(move |idx| self.graph.node_weight_mut(idx))
    }

    /// Get all node IDs (sorted deterministically).
    pub fn node_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.graph.node_weights().map(|n| n.id.as_str()).collect();
        ids.sort();
        ids
    }

    /// Get node count.
    pub fn node_count(&self) -> usize {
        self.graph.node_count()
    }

    /// Build internal structures for scheduling and validate dependencies and cycles.
    pub fn build(&mut self) -> Result<(), SchedulerError> {
        // Clear existing edges
        self.graph.clear_edges();

        // Validate dependencies exist and rebuild edges
        let node_deps: Vec<(NodeIndex, String, Vec<String>)> = self
            .graph
            .node_indices()
            .map(|idx| {
                let node = &self.graph[idx];
                (idx, node.id.clone(), node.dependencies.clone())
            })
            .collect();

        for (idx, id, deps) in node_deps {
            for dep in deps {
                let dep_idx = match self.id_to_index.get(&dep) {
                    Some(&i) => i,
                    None => {
                        return Err(SchedulerError {
                            code: "missing_dependency".to_string(),
                            message: format!("Dependency '{}' does not exist", dep),
                            node_id: Some(id),
                        });
                    }
                };

                // Add edge: dep (upstream source) -> idx (downstream target)
                self.graph.add_edge(dep_idx, idx, DependencyEdge);
            }
        }

        // Detect cycles
        self.detect_cycles()?;

        Ok(())
    }

    /// Detect cycles in the DAG using petgraph algorithms.
    fn detect_cycles(&self) -> Result<(), SchedulerError> {
        if !is_cyclic_directed(&self.graph) {
            return Ok(());
        }

        // Graph contains a cycle. Identify a participating node for the error report.
        for idx in self.graph.node_indices() {
            // Check self-loop
            if self.graph.contains_edge(idx, idx) {
                let node_id = self.graph[idx].id.clone();
                return Err(SchedulerError {
                    code: "cycle_detected".to_string(),
                    message: format!("DAG contains a cycle involving node '{}'", node_id),
                    node_id: Some(node_id),
                });
            }

            // Check if any outgoing neighbor has a directed path back to this node
            for neighbor in self.graph.neighbors_directed(idx, Direction::Outgoing) {
                if has_path_connecting(&self.graph, neighbor, idx, None) {
                    let node_id = self.graph[idx].id.clone();
                    return Err(SchedulerError {
                        code: "cycle_detected".to_string(),
                        message: format!("DAG contains a cycle involving node '{}'", node_id),
                        node_id: Some(node_id),
                    });
                }
            }
        }

        Err(SchedulerError {
            code: "cycle_detected".to_string(),
            message: "DAG contains a cycle".to_string(),
            node_id: None,
        })
    }

    /// Perform topological sort.
    ///
    /// Returns nodes in an order where dependencies are satisfied.
    /// Uses Kahn's algorithm with priority tie-breaking for deterministic ordering.
    pub fn topological_sort(&self) -> Result<Vec<String>, SchedulerError> {
        if self.graph.node_count() == 0 {
            return Ok(Vec::new());
        }

        let mut in_degrees: HashMap<NodeIndex, usize> =
            HashMap::with_capacity(self.graph.node_count());
        let mut heap: BinaryHeap<PriorityItem> = BinaryHeap::new();

        for idx in self.graph.node_indices() {
            let deg = self
                .graph
                .neighbors_directed(idx, Direction::Incoming)
                .count();
            in_degrees.insert(idx, deg);
            if deg == 0 {
                let node = &self.graph[idx];
                heap.push(PriorityItem {
                    priority: node.priority,
                    id: node.id.clone(),
                    idx,
                });
            }
        }

        let mut result = Vec::with_capacity(self.graph.node_count());

        while let Some(item) = heap.pop() {
            result.push(item.id);

            for succ in self.graph.neighbors_directed(item.idx, Direction::Outgoing) {
                if let Some(deg) = in_degrees.get_mut(&succ) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        let succ_node = &self.graph[succ];
                        heap.push(PriorityItem {
                            priority: succ_node.priority,
                            id: succ_node.id.clone(),
                            idx: succ,
                        });
                    }
                }
            }
        }

        if result.len() != self.graph.node_count() {
            return Err(SchedulerError {
                code: "cycle_detected".to_string(),
                message: "DAG contains a cycle, cannot perform topological sort".to_string(),
                node_id: None,
            });
        }

        Ok(result)
    }

    /// Get execution waves (groups of nodes that can run in parallel).
    pub fn execution_waves(&self) -> Result<Vec<ExecutionWave>, SchedulerError> {
        if self.graph.node_count() == 0 {
            return Ok(Vec::new());
        }

        let mut in_degrees: HashMap<NodeIndex, usize> =
            HashMap::with_capacity(self.graph.node_count());
        let mut current_ready: Vec<NodeIndex> = Vec::new();

        for idx in self.graph.node_indices() {
            let deg = self
                .graph
                .neighbors_directed(idx, Direction::Incoming)
                .count();
            in_degrees.insert(idx, deg);
            if deg == 0 {
                current_ready.push(idx);
            }
        }

        let mut waves = Vec::new();
        let mut processed_count = 0;

        while !current_ready.is_empty() {
            current_ready.sort_by(|&a, &b| {
                let pa = self.graph[a].priority;
                let pb = self.graph[b].priority;
                pb.cmp(&pa)
                    .then_with(|| self.graph[a].id.cmp(&self.graph[b].id))
            });

            let wave_num = waves.len();
            let parallel = current_ready.len() > 1;
            let node_ids: Vec<String> = current_ready
                .iter()
                .map(|&idx| self.graph[idx].id.clone())
                .collect();

            processed_count += current_ready.len();

            let mut next_ready = Vec::new();
            for &idx in &current_ready {
                for succ in self.graph.neighbors_directed(idx, Direction::Outgoing) {
                    if let Some(deg) = in_degrees.get_mut(&succ) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            next_ready.push(succ);
                        }
                    }
                }
            }

            waves.push(ExecutionWave::new(wave_num, node_ids, parallel));
            current_ready = next_ready;
        }

        if processed_count != self.graph.node_count() {
            return Err(SchedulerError {
                code: "cycle_detected".to_string(),
                message: "DAG contains a cycle, cannot compute execution waves".to_string(),
                node_id: None,
            });
        }

        Ok(waves)
    }

    /// Get nodes that are ready to execute (all dependencies completed).
    pub fn ready_nodes(&self, completed: &HashSet<&str>) -> Vec<&DagNode> {
        self.graph
            .node_weights()
            .filter(|node| node.is_ready(completed))
            .collect()
    }

    /// Get ready nodes respecting max parallelism.
    pub fn get_ready_nodes(
        &self,
        completed: &HashSet<&str>,
        currently_running: usize,
    ) -> Vec<String> {
        let max_p = if self.max_parallelism == 0 {
            default_max_parallelism()
        } else {
            self.max_parallelism
        };
        if currently_running >= max_p {
            return Vec::new();
        }

        let remaining_slots = max_p - currently_running;

        let mut ready: Vec<String> = self
            .graph
            .node_weights()
            .filter(|node| node.is_ready(completed))
            .map(|node| node.id.clone())
            .collect();

        ready.sort_by(|a, b| {
            let pa = self.get_node(a).map(|n| n.priority).unwrap_or(0);
            let pb = self.get_node(b).map(|n| n.priority).unwrap_or(0);
            pb.cmp(&pa).then_with(|| a.cmp(b))
        });

        ready.truncate(remaining_slots);
        ready
    }

    /// Get the IDs of all nodes that depend on a given node (downstream), sorted deterministically.
    pub fn get_dependents(&self, node_id: &str) -> Vec<&str> {
        if let Some(&idx) = self.id_to_index.get(node_id) {
            let mut dependents: Vec<&str> = self
                .graph
                .neighbors_directed(idx, Direction::Outgoing)
                .map(|succ| self.graph[succ].id.as_str())
                .collect();
            dependents.sort();
            dependents
        } else {
            Vec::new()
        }
    }

    /// Get the dependencies of a given node (upstream), sorted deterministically.
    pub fn get_dependencies(&self, node_id: &str) -> Vec<&str> {
        if let Some(&idx) = self.id_to_index.get(node_id) {
            let mut incoming: Vec<&str> = self
                .graph
                .neighbors_directed(idx, Direction::Incoming)
                .map(|pred| self.graph[pred].id.as_str())
                .collect();
            if !incoming.is_empty() {
                incoming.sort();
                return incoming;
            }
        }
        let mut deps: Vec<&str> = self
            .get_node(node_id)
            .map(|node| node.dependencies.iter().map(|s| s.as_str()).collect())
            .unwrap_or_default();
        deps.sort();
        deps
    }

    /// Mark a node as running.
    pub fn start_node(&mut self, id: &str) -> Result<(), SchedulerError> {
        let node = self.get_node_mut(id).ok_or_else(|| SchedulerError {
            code: "node_not_found".to_string(),
            message: format!("Node '{}' not found", id),
            node_id: Some(id.to_string()),
        })?;

        node.status = NodeStatus::Running;
        Ok(())
    }

    /// Mark a node as completed.
    pub fn complete_node(&mut self, id: &str) -> Result<(), SchedulerError> {
        let node = self.get_node_mut(id).ok_or_else(|| SchedulerError {
            code: "node_not_found".to_string(),
            message: format!("Node '{}' not found", id),
            node_id: Some(id.to_string()),
        })?;

        node.status = NodeStatus::Completed;
        Ok(())
    }

    /// Mark a node as failed.
    pub fn fail_node(&mut self, id: &str, error: Option<&str>) -> Result<(), SchedulerError> {
        let node = self.get_node_mut(id).ok_or_else(|| SchedulerError {
            code: "node_not_found".to_string(),
            message: format!("Node '{}' not found", id),
            node_id: Some(id.to_string()),
        })?;

        node.status = NodeStatus::Failed;
        if let Some(err) = error {
            node.metadata.insert("error".to_string(), err.to_string());
        }
        Ok(())
    }

    /// Mark all dependents of a failed node as skipped.
    pub fn skip_dependents(&mut self, failed_id: &str, reason: &str) -> Vec<String> {
        let mut skipped = Vec::new();
        let start_idx = match self.id_to_index.get(failed_id) {
            Some(&idx) => idx,
            None => return skipped,
        };

        let mut to_skip: VecDeque<NodeIndex> = VecDeque::new();
        for succ in self
            .graph
            .neighbors_directed(start_idx, Direction::Outgoing)
        {
            to_skip.push_back(succ);
        }

        while let Some(node_idx) = to_skip.pop_front() {
            let node = &mut self.graph[node_idx];
            if node.status == NodeStatus::Pending || node.status == NodeStatus::Ready {
                node.status = NodeStatus::Skipped;
                node.metadata
                    .insert("skip_reason".to_string(), reason.to_string());
                let id = node.id.clone();
                skipped.push(id.clone());

                for next in self.graph.neighbors_directed(node_idx, Direction::Outgoing) {
                    let next_id = &self.graph[next].id;
                    if !skipped.contains(next_id) {
                        to_skip.push_back(next);
                    }
                }
            }
        }

        skipped
    }

    /// Get the critical path (longest path through the DAG).
    pub fn critical_path(&self) -> Result<Vec<String>, SchedulerError> {
        if self.graph.node_count() == 0 {
            return Ok(Vec::new());
        }

        let topo_order = self.topological_sort()?;
        let mut longest_path: HashMap<String, usize> = HashMap::new();
        let mut predecessor: HashMap<String, String> = HashMap::new();

        for node_id in &topo_order {
            let node = self.get_node(node_id).unwrap();
            let mut max_pred_len = 0;
            let mut max_pred: Option<String> = None;

            for dep in &node.dependencies {
                if let Some(&len) = longest_path.get(dep) {
                    if len > max_pred_len {
                        max_pred_len = len;
                        max_pred = Some(dep.clone());
                    }
                }
            }

            longest_path.insert(node_id.clone(), max_pred_len + 1);
            if let Some(pred) = max_pred {
                predecessor.insert(node_id.clone(), pred);
            }
        }

        let (end_node, _) = longest_path
            .into_iter()
            .max_by_key(|(_, len)| *len)
            .unwrap_or((topo_order.last().cloned().unwrap_or_default(), 0));

        let mut path = vec![end_node.clone()];
        let mut current = end_node;

        while let Some(pred) = predecessor.get(&current) {
            path.push(pred.clone());
            current = pred.clone();
        }

        path.reverse();
        Ok(path)
    }

    /// Extract a subgraph containing the target nodes and all their transitive dependencies.
    pub fn subgraph(&self, target_ids: &[&str]) -> Result<DagScheduler, SchedulerError> {
        for &id in target_ids {
            if !self.id_to_index.contains_key(id) {
                return Err(SchedulerError {
                    code: "node_not_found".to_string(),
                    message: format!("Node '{}' not found", id),
                    node_id: Some(id.to_string()),
                });
            }
        }

        let mut included_indices = HashSet::new();
        let mut queue = VecDeque::new();

        for &id in target_ids {
            let idx = self.id_to_index[id];
            if included_indices.insert(idx) {
                queue.push_back(idx);
            }
        }

        while let Some(curr) = queue.pop_front() {
            for pred in self.graph.neighbors_directed(curr, Direction::Incoming) {
                if included_indices.insert(pred) {
                    queue.push_back(pred);
                }
            }
        }

        let mut sub = DagScheduler::with_max_parallelism(self.max_parallelism);
        for &idx in &included_indices {
            let original_node = &self.graph[idx];
            let mut new_node = original_node.clone();
            new_node.dependencies.retain(|dep| {
                self.id_to_index
                    .get(dep)
                    .map(|dep_idx| included_indices.contains(dep_idx))
                    .unwrap_or(false)
            });
            sub.add_node(new_node)?;
        }

        sub.build()?;
        Ok(sub)
    }

    /// Get statistics about the DAG.
    #[allow(clippy::field_reassign_with_default)]
    pub fn stats(&self) -> DagStats {
        let mut stats = DagStats::default();
        stats.total_nodes = self.graph.node_count();
        stats.total_dependencies = self.graph.edge_count();
        stats.max_parallelism = self.max_parallelism;

        for node in self.graph.node_weights() {
            match node.status {
                NodeStatus::Pending => stats.pending_count += 1,
                NodeStatus::Ready => stats.ready_count += 1,
                NodeStatus::Running => stats.running_count += 1,
                NodeStatus::Completed => stats.completed_count += 1,
                NodeStatus::Failed => stats.failed_count += 1,
                NodeStatus::Skipped => stats.skipped_count += 1,
            }
        }

        if let Ok(waves) = self.execution_waves() {
            stats.max_depth = waves.len().saturating_sub(1);
            stats.total_waves = waves.len();
            stats.parallelism_ratio = if waves.is_empty() {
                0.0
            } else {
                stats.total_nodes as f64 / waves.len() as f64
            };
            stats.max_wave_size = waves.iter().map(|w| w.nodes.len()).max().unwrap_or(0);
        }

        stats
    }

    /// Check if all nodes are done (completed, failed, or skipped).
    pub fn is_complete(&self) -> bool {
        self.graph.node_weights().all(|node| {
            matches!(
                node.status,
                NodeStatus::Completed | NodeStatus::Failed | NodeStatus::Skipped
            )
        })
    }

    /// Check if any node has failed.
    pub fn has_failures(&self) -> bool {
        self.graph
            .node_weights()
            .any(|node| node.status == NodeStatus::Failed)
    }

    /// Check if execution was successful (all nodes completed, no failures).
    pub fn is_successful(&self) -> bool {
        self.graph
            .node_weights()
            .all(|node| node.status == NodeStatus::Completed)
    }

    /// Get a summary of the scheduler state.
    pub fn summary(&self) -> String {
        let stats = self.stats();
        format!(
            "DagScheduler: {} nodes ({} pending, {} ready, {} running, {} completed, {} failed, {} skipped), max_depth={}, max_parallelism={}",
            stats.total_nodes,
            stats.pending_count,
            stats.ready_count,
            stats.running_count,
            stats.completed_count,
            stats.failed_count,
            stats.skipped_count,
            stats.max_depth,
            stats.max_parallelism
        )
    }

    /// Validate the DAG structure.
    pub fn validate(&self) -> Result<(), Vec<SchedulerError>> {
        let mut errors = Vec::new();

        for node in self.graph.node_weights() {
            for dep in &node.dependencies {
                if !self.id_to_index.contains_key(dep) {
                    errors.push(SchedulerError {
                        code: "missing_dependency".to_string(),
                        message: format!("Dependency '{}' does not exist", dep),
                        node_id: Some(node.id.clone()),
                    });
                }
            }
        }

        let mut clone = self.clone();
        if let Err(e) = clone.build() {
            errors.push(e);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// Export the DAG as a DOT graph for visualization.
    pub fn to_dot(&self) -> String {
        let mut dot = String::new();
        dot.push_str("digraph DAG {\n");
        dot.push_str("  rankdir=TB;\n");
        dot.push_str("  node [shape=box];\n\n");

        for node in self.graph.node_weights() {
            let status = node.status.to_string();
            let color = match node.status {
                NodeStatus::Pending => "gray",
                NodeStatus::Ready => "lightblue",
                NodeStatus::Running => "yellow",
                NodeStatus::Completed => "green",
                NodeStatus::Failed => "red",
                NodeStatus::Skipped => "orange",
            };
            dot.push_str(&format!(
                "  \"{}\" [label=\"{}\\n({})\" style=filled fillcolor={}];\n",
                node.id, node.id, status, color
            ));
        }

        dot.push('\n');

        if self.graph.edge_count() > 0 {
            for edge in self.graph.edge_references() {
                let source = &self.graph[edge.source()].id;
                let target = &self.graph[edge.target()].id;
                dot.push_str(&format!("  \"{}\" -> \"{}\";\n", source, target));
            }
        } else {
            for node in self.graph.node_weights() {
                for dep in &node.dependencies {
                    dot.push_str(&format!("  \"{}\" -> \"{}\";\n", dep, node.id));
                }
            }
        }

        dot.push_str("}\n");
        dot
    }
}

/// Statistics about a DAG.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DagStats {
    /// Total number of nodes.
    pub total_nodes: usize,

    /// Total number of dependency edges.
    pub total_dependencies: usize,

    /// Maximum depth of the DAG (number of waves - 1).
    pub max_depth: usize,

    /// Total number of waves.
    pub total_waves: usize,

    /// Maximum number of nodes in a single wave.
    pub max_wave_size: usize,

    /// Maximum parallelism setting.
    pub max_parallelism: usize,

    /// Average parallelism (nodes / waves).
    pub parallelism_ratio: f64,

    /// Number of pending nodes.
    pub pending_count: usize,

    /// Number of ready nodes.
    pub ready_count: usize,

    /// Number of running nodes.
    pub running_count: usize,

    /// Number of completed nodes.
    pub completed_count: usize,

    /// Number of failed nodes.
    pub failed_count: usize,

    /// Number of skipped nodes.
    pub skipped_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dag_node_creation() {
        let node = DagNode::new("node-1", "Do something");
        assert_eq!(node.id, "node-1");
        assert_eq!(node.prompt, Some("Do something".to_string()));
        assert_eq!(node.status, NodeStatus::Pending);
        assert!(node.dependencies.is_empty());
    }

    #[test]
    fn test_dag_node_with_dependencies() {
        let node = DagNode::new("node-2", "Dependent task")
            .with_dependency("node-1")
            .with_priority(10);

        assert_eq!(node.dependencies, vec!["node-1"]);
        assert_eq!(node.priority, 10);
    }

    #[test]
    fn test_dag_node_is_ready() {
        let node = DagNode::new("node-2", "Task").with_dependency("node-1");

        let mut completed: HashSet<&str> = HashSet::new();
        assert!(!node.is_ready(&completed));

        completed.insert("node-1");
        assert!(node.is_ready(&completed));
    }

    #[test]
    fn test_scheduler_add_node() {
        let mut scheduler = DagScheduler::new();

        let node = DagNode::new("node-1", "Task");
        assert!(scheduler.add_node(node).is_ok());
        assert_eq!(scheduler.node_count(), 1);
    }

    #[test]
    fn test_scheduler_duplicate_node() {
        let mut scheduler = DagScheduler::new();

        scheduler
            .add_node(DagNode::new("node-1", "Task 1"))
            .unwrap();
        let result = scheduler.add_node(DagNode::new("node-1", "Task 2"));

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code, "duplicate_node");
    }

    #[test]
    fn test_scheduler_missing_dependency() {
        let mut scheduler = DagScheduler::new();

        scheduler
            .add_node(DagNode::new("node-2", "Task 2").with_dependency("node-1"))
            .unwrap();
        let result = scheduler.build();

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code, "missing_dependency");
    }

    #[test]
    fn test_topological_sort_simple() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler.add_node(DagNode::new("b", "Task B")).unwrap();
        scheduler.add_node(DagNode::new("c", "Task C")).unwrap();

        scheduler.build().unwrap();

        let order = scheduler.topological_sort().unwrap();
        assert_eq!(order.len(), 3);
        assert!(order.contains(&"a".to_string()));
        assert!(order.contains(&"b".to_string()));
        assert!(order.contains(&"c".to_string()));
    }

    #[test]
    fn test_topological_sort_with_dependencies() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("c", "Task C").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("d", "Task D").with_dependencies(&["b", "c"]))
            .unwrap();

        scheduler.build().unwrap();

        let order = scheduler.topological_sort().unwrap();

        assert!(order.iter().position(|x| x == "a") < order.iter().position(|x| x == "b"));
        assert!(order.iter().position(|x| x == "a") < order.iter().position(|x| x == "c"));
        assert!(order.iter().position(|x| x == "b") < order.iter().position(|x| x == "d"));
        assert!(order.iter().position(|x| x == "c") < order.iter().position(|x| x == "d"));
    }

    #[test]
    fn test_execution_waves() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("c", "Task C").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("d", "Task D").with_dependencies(&["b", "c"]))
            .unwrap();

        scheduler.build().unwrap();

        let waves = scheduler.execution_waves().unwrap();

        assert_eq!(waves.len(), 3);
        assert_eq!(waves[0].nodes, vec!["a"]);
        assert!(!waves[0].parallel);

        assert_eq!(waves[1].nodes.len(), 2);
        assert!(waves[1].nodes.contains(&"b".to_string()));
        assert!(waves[1].nodes.contains(&"c".to_string()));
        assert!(waves[1].parallel);

        assert_eq!(waves[2].nodes, vec!["d"]);
    }

    #[test]
    fn test_cycle_detection() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler.add_node(DagNode::new("b", "Task B")).unwrap();
        scheduler.add_node(DagNode::new("c", "Task C")).unwrap();

        // Create a cycle: a -> b -> c -> a
        scheduler
            .get_node_mut("a")
            .unwrap()
            .dependencies
            .push("c".to_string());
        scheduler
            .get_node_mut("b")
            .unwrap()
            .dependencies
            .push("a".to_string());
        scheduler
            .get_node_mut("c")
            .unwrap()
            .dependencies
            .push("b".to_string());

        let result = scheduler.build();

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code, "cycle_detected");
    }

    #[test]
    fn test_skip_dependents() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("c", "Task C").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("d", "Task D").with_dependencies(&["b", "c"]))
            .unwrap();

        scheduler.build().unwrap();

        scheduler.fail_node("a", Some("Error")).unwrap();

        let skipped = scheduler.skip_dependents("a", "Dependency failed");

        assert_eq!(skipped.len(), 3);
        assert!(skipped.contains(&"b".to_string()));
        assert!(skipped.contains(&"c".to_string()));
        assert!(skipped.contains(&"d".to_string()));

        assert_eq!(scheduler.get_node("b").unwrap().status, NodeStatus::Skipped);
        assert_eq!(scheduler.get_node("c").unwrap().status, NodeStatus::Skipped);
        assert_eq!(scheduler.get_node("d").unwrap().status, NodeStatus::Skipped);
    }

    #[test]
    fn test_critical_path() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("c", "Task C").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("d", "Task D").with_dependencies(&["b", "c"]))
            .unwrap();

        scheduler.build().unwrap();

        let path = scheduler.critical_path().unwrap();
        assert_eq!(path.len(), 3);
    }

    #[test]
    fn test_priority_ordering() {
        let mut scheduler = DagScheduler::new();

        scheduler
            .add_node(DagNode::new("a", "Task A").with_priority(1))
            .unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_priority(3))
            .unwrap();
        scheduler
            .add_node(DagNode::new("c", "Task C").with_priority(2))
            .unwrap();

        scheduler.build().unwrap();

        let order = scheduler.topological_sort().unwrap();

        assert_eq!(order[0], "b");
        assert_eq!(order[1], "c");
        assert_eq!(order[2], "a");
    }

    #[test]
    fn test_stats() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("c", "Task C").with_dependency("a"))
            .unwrap();

        scheduler.build().unwrap();

        let stats = scheduler.stats();

        assert_eq!(stats.total_nodes, 3);
        assert_eq!(stats.total_dependencies, 2);
        assert_eq!(stats.max_depth, 1);
        assert_eq!(stats.pending_count, 3);
    }

    #[test]
    fn test_get_ready_nodes_with_max_parallelism() {
        let mut scheduler = DagScheduler::with_max_parallelism(2);

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler.add_node(DagNode::new("b", "Task B")).unwrap();
        scheduler.add_node(DagNode::new("c", "Task C")).unwrap();

        scheduler.build().unwrap();

        let completed: HashSet<&str> = HashSet::new();

        // With 0 running, should get 2 nodes (max parallelism)
        let ready = scheduler.get_ready_nodes(&completed, 0);
        assert_eq!(ready.len(), 2);

        // With 1 running, should get 1 node
        let ready = scheduler.get_ready_nodes(&completed, 1);
        assert_eq!(ready.len(), 1);

        // With 2 running, should get 0 nodes
        let ready = scheduler.get_ready_nodes(&completed, 2);
        assert!(ready.is_empty());
    }

    #[test]
    fn test_from_team() {
        let mut team = AgentTeam::new("team-1", "Test task");

        let agent1 = SubAgent::new("agent-1", "Task 1");
        let agent2 = SubAgent::new("agent-2", "Task 2").with_dependency("agent-1");
        let agent3 = SubAgent::new("agent-3", "Task 3").with_dependency("agent-1");

        team.add_agent(agent1).expect("unique agent id");
        team.add_agent(agent2).expect("unique agent id");
        team.add_agent(agent3).expect("unique agent id");

        let scheduler = DagScheduler::from_team(&team).unwrap();

        assert_eq!(scheduler.node_count(), 3);

        let waves = scheduler.execution_waves().unwrap();
        assert_eq!(waves.len(), 2);
        assert_eq!(waves[0].nodes, vec!["agent-1"]);
        assert_eq!(waves[1].nodes.len(), 2);
    }

    #[test]
    fn test_from_team_ready_nodes() {
        let mut team = AgentTeam::new("team-1", "Test task");

        let agent1 = SubAgent::new("agent-1", "Task 1");
        let agent2 = SubAgent::new("agent-2", "Task 2").with_dependency("agent-1");

        team.add_agent(agent1).expect("unique agent id");
        team.add_agent(agent2).expect("unique agent id");

        let scheduler = DagScheduler::from_team(&team).unwrap();
        assert_eq!(scheduler.max_parallelism(), 10);

        let completed: HashSet<&str> = HashSet::new();
        let ready = scheduler.get_ready_nodes(&completed, 0);
        assert_eq!(ready, vec!["agent-1"]);
    }

    #[test]
    fn test_is_complete_and_successful() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler.add_node(DagNode::new("b", "Task B")).unwrap();

        scheduler.build().unwrap();

        assert!(!scheduler.is_complete());
        assert!(!scheduler.is_successful());

        scheduler.complete_node("a").unwrap();
        assert!(!scheduler.is_complete());
        assert!(!scheduler.is_successful());

        scheduler.complete_node("b").unwrap();
        assert!(scheduler.is_complete());
        assert!(scheduler.is_successful());

        scheduler.fail_node("a", Some("Error")).unwrap();
        assert!(scheduler.is_complete());
        assert!(!scheduler.is_successful());
        assert!(scheduler.has_failures());
    }

    #[test]
    fn test_to_dot() {
        let mut scheduler = DagScheduler::new();

        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();

        scheduler.build().unwrap();

        let dot = scheduler.to_dot();

        assert!(dot.contains("digraph DAG"));
        assert!(dot.contains("\"a\""));
        assert!(dot.contains("\"b\""));
        assert!(dot.contains("\"a\" -> \"b\""));
    }

    #[test]
    fn test_detect_cycle_self_reference() {
        let mut scheduler = DagScheduler::new();
        scheduler
            .add_node(DagNode::new("A", "Task A").with_dependency("A"))
            .unwrap();

        let result = scheduler.build();
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code, "cycle_detected");
        assert_eq!(err.node_id.as_deref(), Some("A"));
    }

    #[test]
    fn test_detect_cycle_multinode() {
        let mut scheduler = DagScheduler::new();
        scheduler
            .add_node(DagNode::new("A", "Task A").with_dependency("C"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("B", "Task B").with_dependency("A"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("C", "Task C").with_dependency("B"))
            .unwrap();

        let result = scheduler.build();
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code, "cycle_detected");
        assert!(err.node_id.is_some());
        let cycle_node = err.node_id.unwrap();
        assert!(["A", "B", "C"].contains(&cycle_node.as_str()));
    }

    #[test]
    fn test_remove_node_consistency() {
        let mut scheduler = DagScheduler::new();
        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();
        scheduler
            .add_node(DagNode::new("c", "Task C").with_dependency("b"))
            .unwrap();
        scheduler.build().unwrap();
        assert_eq!(scheduler.node_count(), 3);

        // Remove node "c"
        let removed = scheduler.remove_node("c");
        assert!(removed.is_some());
        assert_eq!(removed.unwrap().id, "c");
        assert_eq!(scheduler.node_count(), 2);
        assert!(scheduler.get_node("c").is_none());

        // Graph remains consistent and topological sort works for remaining nodes
        let topo = scheduler.topological_sort().unwrap();
        assert_eq!(topo, vec!["a", "b"]);

        // Now test removing intermediate node "y" from a new graph x -> y -> z
        let mut s2 = DagScheduler::new();
        s2.add_node(DagNode::new("x", "Task X")).unwrap();
        s2.add_node(DagNode::new("y", "Task Y").with_dependency("x"))
            .unwrap();
        s2.add_node(DagNode::new("z", "Task Z").with_dependency("y"))
            .unwrap();
        s2.build().unwrap();

        // Remove intermediate node "y"
        let rem_y = s2.remove_node("y");
        assert!(rem_y.is_some());
        assert_eq!(s2.node_count(), 2);
        // z's dependency on y was cleaned up, leaving x and z valid
        assert_eq!(s2.get_dependencies("z"), Vec::<&str>::new());
        assert!(s2.build().is_ok());
        let topo2 = s2.topological_sort().unwrap();
        assert_eq!(topo2.len(), 2);
        assert!(topo2.contains(&"x".to_string()));
        assert!(topo2.contains(&"z".to_string()));
    }

    #[test]
    fn test_disconnected_components_waves() {
        let mut scheduler = DagScheduler::new();
        // Component 1: a1 -> b1
        scheduler.add_node(DagNode::new("a1", "Task A1")).unwrap();
        scheduler
            .add_node(DagNode::new("b1", "Task B1").with_dependency("a1"))
            .unwrap();
        // Component 2: a2 -> b2
        scheduler.add_node(DagNode::new("a2", "Task A2")).unwrap();
        scheduler
            .add_node(DagNode::new("b2", "Task B2").with_dependency("a2"))
            .unwrap();

        scheduler.build().unwrap();
        let waves = scheduler.execution_waves().unwrap();
        assert_eq!(waves.len(), 2);
        // Wave 0 contains a1 and a2
        assert_eq!(waves[0].nodes.len(), 2);
        assert!(waves[0].nodes.contains(&"a1".to_string()));
        assert!(waves[0].nodes.contains(&"a2".to_string()));
        assert!(waves[0].parallel);
        // Wave 1 contains b1 and b2
        assert_eq!(waves[1].nodes.len(), 2);
        assert!(waves[1].nodes.contains(&"b1".to_string()));
        assert!(waves[1].nodes.contains(&"b2".to_string()));
        assert!(waves[1].parallel);
    }

    #[test]
    fn test_subgraph_extraction() {
        let mut scheduler = DagScheduler::new();
        // Graph:
        // a -> b -> d
        // c -> d
        // e (independent)
        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();
        scheduler.add_node(DagNode::new("c", "Task C")).unwrap();
        scheduler
            .add_node(DagNode::new("d", "Task D").with_dependencies(&["b", "c"]))
            .unwrap();
        scheduler.add_node(DagNode::new("e", "Task E")).unwrap();

        scheduler.build().unwrap();

        // Subgraph for target ["b"] should only include "a" and "b"
        let sub = scheduler.subgraph(&["b"]).unwrap();
        assert_eq!(sub.node_count(), 2);
        assert!(sub.get_node("a").is_some());
        assert!(sub.get_node("b").is_some());
        assert!(sub.get_node("c").is_none());
        assert!(sub.get_node("d").is_none());
        assert!(sub.get_node("e").is_none());

        let topo = sub.topological_sort().unwrap();
        assert_eq!(topo, vec!["a", "b"]);

        // Target not found error
        assert!(scheduler.subgraph(&["unknown"]).is_err());
    }

    #[test]
    fn test_serde_roundtrip() {
        let mut scheduler = DagScheduler::with_max_parallelism(4);
        scheduler.add_node(DagNode::new("a", "Task A")).unwrap();
        scheduler
            .add_node(DagNode::new("b", "Task B").with_dependency("a"))
            .unwrap();
        scheduler.build().unwrap();

        let json = serde_json::to_string(&scheduler).unwrap();
        let deserialized: DagScheduler = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.node_count(), 2);
        assert_eq!(deserialized.max_parallelism(), 4);
        assert_eq!(deserialized.topological_sort().unwrap(), vec!["a", "b"]);
    }

    #[test]
    fn test_performance_large_dag() {
        let mut scheduler = DagScheduler::new();
        let total_nodes = 1000;

        // Construct 1,000 nodes where node_i depends on node_(i-5)
        for i in 0..total_nodes {
            let id = format!("node_{:04}", i);
            let mut node = DagNode::new(&id, format!("Prompt {}", i));
            if i >= 5 {
                let dep = format!("node_{:04}", i - 5);
                node = node.with_dependency(&dep);
            }
            scheduler.add_node(node).unwrap();
        }

        scheduler.build().unwrap();
        assert_eq!(scheduler.node_count(), total_nodes);

        let start = std::time::Instant::now();
        let topo = scheduler.topological_sort().unwrap();
        let topo_elapsed = start.elapsed();

        assert_eq!(topo.len(), total_nodes);
        assert!(
            topo_elapsed.as_millis() < 50,
            "topological_sort took {:?} (expected < 50ms in debug)",
            topo_elapsed
        );

        let start_waves = std::time::Instant::now();
        let waves = scheduler.execution_waves().unwrap();
        let waves_elapsed = start_waves.elapsed();

        assert_eq!(waves.len(), 200);
        assert!(
            waves_elapsed.as_millis() < 50,
            "execution_waves took {:?} (expected < 50ms in debug)",
            waves_elapsed
        );
    }

    #[test]
    fn ready_predicate_agrees_with_can_schedule() {
        let mut node = DagNode::new("worker", "do work").with_dependency("blocker");
        assert!(!node.is_ready(&HashSet::new()));
        assert!(node.can_schedule(), "pending node is schedulable");

        node.status = NodeStatus::Ready;
        assert!(!node.is_ready(&HashSet::new()), "deps are still unmet");
        let completed: HashSet<&str> = ["blocker"].into_iter().collect();
        assert!(
            node.is_ready(&completed),
            "a Ready node with deps met must be visible to the scheduler loop"
        );
        assert!(node.can_schedule());

        node.status = NodeStatus::Running;
        assert!(!node.is_ready(&completed));
        assert!(!node.can_schedule());
    }
}

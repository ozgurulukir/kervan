//! Additional scheduler tests kept out of `scheduler.rs` to stay under the
//! file-length allowlist cap.

use super::*;

#[test]
fn detect_cycles_identifies_cycle_member_in_500_node_graph() {
    let mut scheduler = DagScheduler::new();

    for i in 0..497 {
        let id = format!("n{i:03}");
        let mut node = DagNode::new(&id, "acyclic");
        if i > 0 {
            node = node.with_dependency(format!("n{:03}", i - 1));
        }
        scheduler.add_node(node).unwrap();
    }

    // Attach a 3-node cycle (cycle_a -> cycle_b -> cycle_c -> cycle_a) off n248.
    scheduler
        .add_node(DagNode::new("cycle_a", "a").with_dependencies(&["n248", "cycle_c"]))
        .unwrap();
    scheduler
        .add_node(DagNode::new("cycle_b", "b").with_dependency("cycle_a"))
        .unwrap();
    scheduler
        .add_node(DagNode::new("cycle_c", "c").with_dependency("cycle_b"))
        .unwrap();

    assert_eq!(scheduler.node_count(), 500);
    let err = scheduler.build().unwrap_err();
    assert_eq!(err.code, "cycle_detected");
    assert!(
        matches!(
            err.node_id.as_deref(),
            Some("cycle_a" | "cycle_b" | "cycle_c")
        ),
        "expected node_id in 3-node cycle, got {:?}",
        err.node_id
    );
}

#[test]
fn detect_cycles_reports_self_loop_node() {
    let mut scheduler = DagScheduler::new();
    scheduler.add_node(DagNode::new("root", "root")).unwrap();
    scheduler
        .add_node(DagNode::new("self_loop", "loop").with_dependencies(&["root", "self_loop"]))
        .unwrap();

    let err = scheduler.build().unwrap_err();
    assert_eq!(err.code, "cycle_detected");
    assert_eq!(err.node_id.as_deref(), Some("self_loop"));
}

/// Regression guard: cycle detection must stay iterative. A recursive SCC
/// walk overflows the stack on a chain this deep (the old `tarjan_scc`
/// code aborted around 30k nodes on a 2 MB stack); `build()` on a 50k-node
/// chain must succeed in O(V + E).
#[test]
fn build_accepts_a_50k_node_dependency_chain() {
    let mut scheduler = DagScheduler::new();
    for i in 0..50_000 {
        let id = format!("n{i:05}");
        let mut node = DagNode::new(&id, "chain");
        if i > 0 {
            node = node.with_dependency(format!("n{:05}", i - 1));
        }
        scheduler.add_node(node).unwrap();
    }

    scheduler.build().unwrap();
    assert_eq!(scheduler.node_count(), 50_000);
}

#[test]
fn skip_dependents_diamond_skips_each_reachable_node_once() {
    let mut scheduler = DagScheduler::new();
    scheduler.add_node(DagNode::new("a", "root")).unwrap();
    scheduler
        .add_node(DagNode::new("b", "left").with_dependency("a"))
        .unwrap();
    scheduler
        .add_node(DagNode::new("c", "right").with_dependency("a"))
        .unwrap();
    scheduler
        .add_node(DagNode::new("d", "join").with_dependencies(&["b", "c"]))
        .unwrap();
    scheduler
        .add_node(DagNode::new("e", "tail").with_dependencies(&["b", "c", "d"]))
        .unwrap();
    scheduler
        .add_node(DagNode::new("unrelated", "independent"))
        .unwrap();

    scheduler.build().unwrap();
    scheduler.fail_node("a", Some("boom")).unwrap();

    let skipped = scheduler.skip_dependents("a", "dependency failed");
    let unique: HashSet<&str> = skipped.iter().map(String::as_str).collect();
    assert_eq!(skipped.len(), 4);
    assert_eq!(unique.len(), skipped.len());
    for id in ["b", "c", "d", "e"] {
        assert!(unique.contains(id), "missing skipped node {id}");
        let node = scheduler.get_node(id).unwrap();
        assert_eq!(node.status, NodeStatus::Skipped);
        assert_eq!(
            node.metadata.get("skip_reason").map(String::as_str),
            Some("dependency failed")
        );
    }
    assert_eq!(
        scheduler.get_node("unrelated").unwrap().status,
        NodeStatus::Pending
    );
}

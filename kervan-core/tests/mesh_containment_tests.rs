//! Worktree containment for remote mesh task execution (#669).
//!
//! `ExtractionGuard::assert_worktree_containment` decides whether a remote
//! agent's target path stays inside its ephemeral worktree. The case pinned
//! here is the no-state-root sentinel: an empty base is what the state-root
//! resolver hands back when neither `KERVAN_HOME` nor `HOME`/`USERPROFILE`
//! resolves, and every candidate trivially "contains" itself against `""` — so
//! the check must fail closed instead of passing.

use kervan_core::mesh::extraction::{ExtractionError, ExtractionGuard};
use std::path::Path;

#[test]
fn an_empty_base_is_refused_rather_than_containing_everything() {
    for target in [
        Path::new("src/main.rs"),
        Path::new("/var/workspace/agent-worktree/Cargo.toml"),
    ] {
        let res = ExtractionGuard::assert_worktree_containment(Path::new(""), target);
        assert!(
            matches!(res, Err(ExtractionError::WorktreeEscape { .. })),
            "an empty base must be refused, got {res:?} for {target:?}"
        );
    }
}

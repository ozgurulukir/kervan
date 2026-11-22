//! Pins the exact `Display` output of the five error types migrated to
//! `thiserror` in #610, so the refactor is provably behavior-neutral.

use kervan_core::engine::memory::store::MemoryError;
use kervan_core::engine::team::executor::TeamError;
use kervan_core::engine::team::scheduler::SchedulerError;
use kervan_core::mesh::cas::CasTransferError;
use kervan_core::models::message::ValidationError;

#[test]
fn validation_error_display_unchanged() {
    let err = ValidationError {
        field: "prompt".into(),
        message: "too long".into(),
    };
    assert_eq!(err.to_string(), "validation error on 'prompt': too long");
}

#[test]
fn scheduler_error_display_unchanged_with_and_without_node() {
    let bare = SchedulerError {
        code: "CYCLE".into(),
        message: "loop".into(),
        node_id: None,
    };
    assert_eq!(bare.to_string(), "[CYCLE]: loop");
    let with_node = SchedulerError {
        node_id: Some("n1".into()),
        ..bare
    };
    assert_eq!(with_node.to_string(), "[CYCLE] n1: loop");
}

#[test]
fn team_error_display_unchanged_with_and_without_agent() {
    let bare = TeamError {
        code: "FAIL".into(),
        message: "boom".into(),
        agent_id: None,
        tokens_used: 0,
        cost_usd: 0.0,
    };
    assert_eq!(bare.to_string(), "[FAIL]: boom");
    let with_agent = TeamError {
        agent_id: Some("a1".into()),
        ..bare
    };
    assert_eq!(with_agent.to_string(), "[FAIL] a1: boom");
}

#[test]
fn memory_error_display_and_source_unchanged() {
    let io = MemoryError::from(std::io::Error::other("disk"));
    assert_eq!(io.to_string(), "IO error: disk");
    assert!(std::error::Error::source(&io).is_some());

    let corrupted = MemoryError::Corrupted {
        line: 3,
        reason: "bad json".into(),
    };
    assert_eq!(corrupted.to_string(), "Corrupted entry at line 3: bad json");
    assert!(std::error::Error::source(&corrupted).is_none());

    assert_eq!(
        MemoryError::InvalidId("ambiguous".into()).to_string(),
        "Invalid ID: ambiguous"
    );

    let rejected = MemoryError::Rejected("credential pattern".into());
    assert_eq!(rejected.to_string(), "credential pattern");
    assert!(std::error::Error::source(&rejected).is_none());

    // `#[from]` must wire `serde_json::Error` as the source, not just Display.
    let serde_err: serde_json::Error = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
    let serde_memory = MemoryError::from(serde_err);
    assert!(serde_memory
        .to_string()
        .starts_with("Serialization error: "));
    assert!(std::error::Error::source(&serde_memory).is_some());
}

#[test]
fn cas_transfer_error_display_unchanged() {
    assert_eq!(
        CasTransferError::Unauthorized("proj".into()).to_string(),
        "peer is not authorized for project 'proj' (tenant boundary, fail-closed)"
    );
    assert_eq!(
        CasTransferError::NotFound("urn:x".into()).to_string(),
        "artifact 'urn:x' not found on peer"
    );
    assert_eq!(
        CasTransferError::Oversize { size: 100, cap: 10 }.to_string(),
        "artifact size 100 exceeds CAS cap 10"
    );
    assert_eq!(
        CasTransferError::ChecksumMismatch {
            expected: "a".into(),
            actual: "b".into(),
        }
        .to_string(),
        "CAS checksum mismatch: expected a, got b"
    );
    assert_eq!(
        CasTransferError::Aborted("cancelled".into()).to_string(),
        "CAS transfer aborted: cancelled"
    );
    assert_eq!(
        CasTransferError::Internal("oops".into()).to_string(),
        "CAS internal error: oops"
    );
}

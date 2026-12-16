//! Config tests for session retention and maintenance keys (#805, #810, #1171).

use super::*;
use crate::config_keys::{descriptor_for, TIER_GLOBAL, TIER_PROJECT, TIER_SET};

#[test]
fn defaults_come_from_the_archiver_and_the_pruner() {
    let config = KervanConfig::default();
    assert_eq!(
        config.session_retention_days,
        crate::engine::session_persistence::DEFAULT_ARCHIVE_AGE_DAYS
    );
    assert_eq!(
        config.session_prune_interval_hours,
        crate::engine::session_maintenance::DEFAULT_PRUNE_INTERVAL_HOURS
    );
    assert_eq!(
        config.session_archive_max_days,
        crate::engine::session_persistence::DEFAULT_ARCHIVE_MAX_DAYS
    );
    assert_eq!(
        config.session_transcript_max_bytes,
        crate::engine::session_transcript_maintenance::DEFAULT_TRANSCRIPT_MAX_BYTES
    );
}

#[test]
fn retention_keys_are_global_and_set_only() {
    for key in [
        "session_retention_days",
        "session_prune_interval_hours",
        "session_archive_max_days",
        "session_transcript_max_bytes",
        "turn_stall_threshold_secs",
    ] {
        let descriptor = descriptor_for(key).expect("registered key");
        assert_eq!(
            descriptor.tiers & TIER_PROJECT,
            0,
            "{key} must not be project-writable"
        );
        assert_ne!(
            descriptor.tiers & TIER_GLOBAL,
            0,
            "{key} must be global-writable"
        );
        assert_ne!(
            descriptor.tiers & TIER_SET,
            0,
            "{key} must be config.set-able"
        );
    }
}

#[test]
fn a_workspace_config_cannot_rewrite_the_retention_window() {
    // Trim redundant blank lines/comments to preserve config.rs cap.
    let mut config = KervanConfig::default();
    config.merge_project_override(&serde_json::json!({
        "session_retention_days": 1,
        "session_prune_interval_hours": 1,
        "session_archive_max_days": 1,
        "session_transcript_max_bytes": 1,
        "turn_stall_threshold_secs": 1,
    }));
    assert_eq!(
        config.turn_stall_threshold_secs,
        crate::engine::turn_progress::DEFAULT_TURN_STALL_THRESHOLD_SECS
    );
    assert_eq!(
        config.session_retention_days,
        crate::engine::session_persistence::DEFAULT_ARCHIVE_AGE_DAYS
    );
    assert_eq!(
        config.session_prune_interval_hours,
        crate::engine::session_maintenance::DEFAULT_PRUNE_INTERVAL_HOURS
    );
    assert_eq!(
        config.session_archive_max_days,
        crate::engine::session_persistence::DEFAULT_ARCHIVE_MAX_DAYS
    );
    assert_eq!(
        config.session_transcript_max_bytes,
        crate::engine::session_transcript_maintenance::DEFAULT_TRANSCRIPT_MAX_BYTES
    );
}

#[test]
fn archive_lifetime_can_be_set_at_the_global_tier() {
    let mut config = KervanConfig::default();
    let result = apply_config_mutation(
        &mut config,
        "session_archive_max_days",
        serde_json::json!(45),
        false,
    );
    assert!(
        result.is_ok(),
        "global/set key must be writable: {result:?}"
    );
    assert_eq!(config.session_archive_max_days, 45);
}

#[test]
fn transcript_bound_can_be_set_at_the_global_tier() {
    let mut config = KervanConfig::default();
    let result = apply_config_mutation(
        &mut config,
        "session_transcript_max_bytes",
        serde_json::json!(4_194_304),
        false,
    );
    assert!(
        result.is_ok(),
        "global/set key must be writable: {result:?}"
    );
    assert_eq!(config.session_transcript_max_bytes, 4_194_304);
}

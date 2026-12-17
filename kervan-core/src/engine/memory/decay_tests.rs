//! #1189 regression: a second decay pass must not exponentiate importance.
//! Split out of `decay.rs` to keep the module under its file-length cap.

use super::*;
use crate::engine::memory::store::MemoryCategory;

fn create_test_memory(importance: f64) -> MemoryEntry {
    MemoryEntry {
        id: "test-id".to_string(),
        content: "test content".to_string(),
        category: MemoryCategory::Fact,
        created_at: chrono::Utc::now().to_rfc3339(),
        source: "test".to_string(),
        importance,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
    }
}

#[test]
fn test_default_config_values() {
    let config = DecayConfig::default();
    assert!((config.decay_rate - 0.99).abs() < f64::EPSILON);
    assert!((config.recall_boost - 0.1).abs() < f64::EPSILON);
    assert!((config.confirm_boost - 0.2).abs() < f64::EPSILON);
    assert!((config.reject_penalty - 0.3).abs() < f64::EPSILON);
    assert!((config.archive_threshold - 0.1).abs() < f64::EPSILON);
    assert_eq!(config.max_entries, 1000);
    assert_eq!(config.cleanup_interval_hours, 24);
}

#[test]
fn test_decay_score_no_decay() {
    let memory = create_test_memory(0.5);
    let config = DecayConfig::default();
    let result = decay_score(&memory, 0.0, &config);
    assert!((result - 0.5).abs() < f64::EPSILON);
}

#[test]
fn test_decay_score_one_day() {
    let memory = create_test_memory(1.0);
    let config = DecayConfig::default();
    let result = decay_score(&memory, 1.0, &config);
    // 1.0 * 0.99^1 = 0.99
    assert!((result - 0.99).abs() < 0.001);
}

#[test]
fn test_decay_score_ten_days() {
    let memory = create_test_memory(1.0);
    let config = DecayConfig::default();
    let result = decay_score(&memory, 10.0, &config);
    // 1.0 * 0.99^10 ≈ 0.904
    assert!((result - 0.904).abs() < 0.01);
}

#[test]
fn test_decay_score_thirty_days() {
    let memory = create_test_memory(1.0);
    let config = DecayConfig::default();
    let result = decay_score(&memory, 30.0, &config);
    // 1.0 * 0.99^30 ≈ 0.739
    assert!((result - 0.739).abs() < 0.01);
}

#[test]
fn test_boost_on_recall() {
    let mut memory = create_test_memory(0.5);
    let config = DecayConfig::default();
    boost_on_recall(&mut memory, &config);
    assert!((memory.importance - 0.6).abs() < f64::EPSILON);
    assert_eq!(memory.recall_count, 1);
    assert!(memory.last_recalled_at.is_some());
}

#[test]
fn test_boost_on_recall_caps_at_one() {
    let mut memory = create_test_memory(0.95);
    let config = DecayConfig::default();
    boost_on_recall(&mut memory, &config);
    assert!((memory.importance - 1.0).abs() < f64::EPSILON);
}

#[test]
fn test_boost_on_confirm() {
    let mut memory = create_test_memory(0.5);
    let config = DecayConfig::default();
    boost_on_confirm(&mut memory, &config);
    assert!((memory.importance - 0.7).abs() < f64::EPSILON);
    assert_eq!(memory.recall_count, 1);
    assert!(memory.last_recalled_at.is_some());
}

#[test]
fn test_boost_on_confirm_caps_at_one() {
    let mut memory = create_test_memory(0.9);
    let config = DecayConfig::default();
    boost_on_confirm(&mut memory, &config);
    assert!((memory.importance - 1.0).abs() < f64::EPSILON);
}

#[test]
fn test_penalize_on_reject() {
    let mut memory = create_test_memory(0.5);
    let config = DecayConfig::default();
    penalize_on_reject(&mut memory, &config);
    assert!((memory.importance - 0.2).abs() < f64::EPSILON);
}

#[test]
fn test_penalize_on_reject_floors_at_zero() {
    let mut memory = create_test_memory(0.1);
    let config = DecayConfig::default();
    penalize_on_reject(&mut memory, &config);
    assert!((memory.importance - 0.0).abs() < f64::EPSILON);
}

#[test]
fn test_should_archive_below_threshold() {
    let memory = create_test_memory(0.05);
    let config = DecayConfig::default();
    assert!(should_archive(&memory, &config));
}

#[test]
fn test_should_archive_above_threshold() {
    let memory = create_test_memory(0.5);
    let config = DecayConfig::default();
    assert!(!should_archive(&memory, &config));
}

#[test]
fn test_should_archive_at_threshold() {
    let memory = create_test_memory(0.1);
    let config = DecayConfig::default();
    // At threshold is NOT below threshold, so should not archive
    assert!(!should_archive(&memory, &config));
}

#[test]
fn test_apply_decay_marks_for_archive() {
    let mut memories = vec![MemoryEntry {
        id: "old".to_string(),
        content: "old memory".to_string(),
        category: MemoryCategory::Fact,
        created_at: "2020-01-01T00:00:00Z".to_string(), // Very old
        source: "test".to_string(),
        importance: 0.5,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
    }];
    let config = DecayConfig::default();
    let to_archive = apply_decay(&mut memories, &config);

    // After many years of decay, this should be archived
    assert!(memories[0].archived);
    assert_eq!(to_archive, vec!["old".to_string()]);
}

#[test]
fn test_apply_decay_skips_archived() {
    let mut memories = vec![MemoryEntry {
        id: "already-archived".to_string(),
        content: "archived memory".to_string(),
        category: MemoryCategory::Fact,
        created_at: "2020-01-01T00:00:00Z".to_string(),
        source: "test".to_string(),
        importance: 0.01, // Very low
        recall_count: 0,
        last_recalled_at: None,
        archived: true, // Already archived
    }];
    let config = DecayConfig::default();
    let to_archive = apply_decay(&mut memories, &config);

    // Should not double-archive
    assert!(to_archive.is_empty());
}

#[test]
fn test_config_serialization_roundtrip() {
    let original = DecayConfig {
        decay_rate: 0.95,
        recall_boost: 0.15,
        confirm_boost: 0.25,
        reject_penalty: 0.35,
        archive_threshold: 0.15,
        max_entries: 500,
        cleanup_interval_hours: 12,
        prompt_char_budget: 6000,
        decision_extraction: DecisionExtractionConfig {
            enabled: false,
            min_importance: 0.6,
        },
    };
    let json = serde_json::to_string(&original).unwrap();
    let parsed: DecayConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(original, parsed);
}

#[test]
fn test_config_deserialization_with_defaults() {
    // Only specify some fields, rest should be defaults
    let json = r#"{"decay_rate": 0.95}"#;
    let config: DecayConfig = serde_json::from_str(json).unwrap();
    assert!((config.decay_rate - 0.95).abs() < f64::EPSILON);
    assert!((config.recall_boost - 0.1).abs() < f64::EPSILON); // default
    assert!((config.confirm_boost - 0.2).abs() < f64::EPSILON); // default
                                                                // Absent decision_extraction section falls back to current behavior
    assert!(config.decision_extraction.enabled);
    assert!((config.decision_extraction.min_importance - 0.85).abs() < f64::EPSILON);
}

#[test]
fn test_decision_extraction_config_defaults_and_overrides() {
    let config: DecayConfig = serde_json::from_str("{}").unwrap();
    assert!(config.decision_extraction.enabled);
    assert!((config.decision_extraction.min_importance - 0.85).abs() < f64::EPSILON);

    let config: DecayConfig =
        serde_json::from_str(r#"{"decision_extraction": {"min_importance": 0.5}}"#).unwrap();
    assert!(config.decision_extraction.enabled); // partial section keeps default
    assert!((config.decision_extraction.min_importance - 0.5).abs() < f64::EPSILON);

    let config: DecayConfig =
        serde_json::from_str(r#"{"decision_extraction": {"enabled": false}}"#).unwrap();
    assert!(!config.decision_extraction.enabled);
    assert!((config.decision_extraction.min_importance - 0.85).abs() < f64::EPSILON);
}

#[test]
fn test_config_deserialization_prompt_budget_default_and_override() {
    let config: DecayConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(config.prompt_char_budget, 6000);
    let config: DecayConfig = serde_json::from_str(r#"{"prompt_char_budget": 12000}"#).unwrap();
    assert_eq!(config.prompt_char_budget, 12000);
}

#[test]
fn test_apply_decay_twice_equals_once() {
    let created_at = (chrono::Utc::now() - chrono::Duration::days(2)).to_rfc3339();
    let mut memories = vec![MemoryEntry {
        id: "repeat".to_string(),
        content: "repeated decay".to_string(),
        category: MemoryCategory::Fact,
        created_at,
        source: "test".to_string(),
        importance: 0.5,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
    }];
    let config = DecayConfig::default();
    apply_decay(&mut memories, &config);
    let once = memories[0].importance;
    let anchor = memories[0].last_recalled_at.clone();
    assert!(
        once < 0.5 && once > 0.1 && anchor.is_some(),
        "decay must advance the anchor"
    );
    apply_decay(&mut memories, &config);
    assert_eq!(
        memories[0].importance, once,
        "a second pass must not exponentiate again"
    );
}

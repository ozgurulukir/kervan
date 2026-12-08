//! `projectsList` trust-scope label tests (#868, #885, #887).
//!
//! Sibling of `projects_list.rs` (declared with `#[path]`), split out to keep
//! that file under the 300-line cap. Hermetic: tempdirs and an injected
//! resolved-remote map, no real git repo.

use super::*;
use kervan_core::engine::trust::{build_entry, TrustGrantVia, TrustScope};

fn trust_scope_label(
    gate: &TrustGateConfig,
    cwd: &str,
    remotes: &HashMap<String, Option<String>>,
) -> &'static str {
    trust_scope_label_for_entry(gate, matched_entry(gate, cwd), remotes)
}

#[test]
fn trust_scope_label_names_the_step_that_gates_creation() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_string_lossy().to_string();
    let mut gate = TrustGateConfig {
        enabled: true,
        ..Default::default()
    };
    assert_eq!(trust_scope_label(&gate, &cwd, &HashMap::new()), "none");

    gate.trusted_workspaces.push(build_entry(
        dir.path(),
        TrustScope::Full,
        TrustGrantVia::Config,
    ));
    assert_eq!(trust_scope_label(&gate, &cwd, &HashMap::new()), "full");

    gate.trusted_workspaces[0].scope = TrustScope::ReadOnly;
    assert_eq!(trust_scope_label(&gate, &cwd, &HashMap::new()), "read-only");
}

/// #887: the sidebar's false alarm. A default install is shadow mode, where
/// nothing is enforced and no entry is applied, so every row is `"off"` —
/// not the `"none"` that the panel painted red on a workspace we could use.
#[test]
fn a_shadow_mode_gate_reports_off_for_every_row() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_string_lossy().to_string();
    let mut shadow = TrustGateConfig::default();
    assert!(!shadow.enabled, "shadow mode is the shipped default");
    assert_eq!(trust_scope_label(&shadow, &cwd, &HashMap::new()), "off");

    // Even a registered entry is `"off"`: while shadowing, `gate()` returns
    // `ShadowPass` before the registry and the bridge is seeded `Unchecked`,
    // so the entry grants nothing and the badge must not imply it does.
    shadow.trusted_workspaces.push(build_entry(
        dir.path(),
        TrustScope::Full,
        TrustGrantVia::Config,
    ));
    assert_eq!(trust_scope_label(&shadow, &cwd, &HashMap::new()), "off");
    assert!(matches!(
        kervan_core::engine::trust::gate(&shadow, dir.path(), false, true),
        kervan_core::engine::trust::GateOutcome::ShadowPass { .. }
    ));

    // Same registry, enforcement on: the entry is real, and its absence is a
    // refusal — the two states the label has to keep apart.
    let enforcing = TrustGateConfig {
        enabled: true,
        ..shadow
    };
    assert_eq!(trust_scope_label(&enforcing, &cwd, &HashMap::new()), "full");
    let untrusted = TrustGateConfig {
        enabled: true,
        ..Default::default()
    };
    assert_eq!(trust_scope_label(&untrusted, &cwd, &HashMap::new()), "none");
}

/// #885: a recorded origin that still matches keeps the entry's scope.
#[test]
fn a_matching_origin_keeps_the_entry_scope() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = TrustGateConfig {
        enabled: true,
        ..Default::default()
    };
    let mut entry = build_entry(dir.path(), TrustScope::Full, TrustGrantVia::Config);
    entry.git_remote = Some("git@host:a".into());
    let cwd = entry.canonical_path.clone();
    gate.trusted_workspaces.push(entry);
    let mut remotes = HashMap::new();
    remotes.insert(cwd.clone(), Some("git@host:a".to_string()));
    assert_eq!(trust_scope_label(&gate, &cwd, &remotes), "full");
}

/// #885: origin re-pointed after the grant -> `none` (the gate's `RemoteChanged`).
#[test]
fn a_changed_origin_downgrades_to_none() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = TrustGateConfig {
        enabled: true,
        ..Default::default()
    };
    let mut entry = build_entry(dir.path(), TrustScope::Full, TrustGrantVia::Config);
    entry.git_remote = Some("git@host:a".into());
    let cwd = entry.canonical_path.clone();
    gate.trusted_workspaces.push(entry);
    let mut remotes = HashMap::new();
    remotes.insert(cwd.clone(), Some("git@host:b".to_string()));
    assert_eq!(trust_scope_label(&gate, &cwd, &remotes), "none");
}

/// #885: an unresolved remote (key absent) fails closed to `none`.
#[test]
fn an_unresolved_remote_fails_closed_to_none() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = TrustGateConfig {
        enabled: true,
        ..Default::default()
    };
    let mut entry = build_entry(dir.path(), TrustScope::Full, TrustGrantVia::Config);
    entry.git_remote = Some("git@host:a".into());
    let cwd = entry.canonical_path.clone();
    gate.trusted_workspaces.push(entry);
    assert_eq!(trust_scope_label(&gate, &cwd, &HashMap::new()), "none");
}

/// #885: a disabled gate short-circuits to `off` before any entry or probe.
#[test]
fn a_disabled_gate_reports_off() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_string_lossy().to_string();
    let gate = TrustGateConfig::default();
    assert_eq!(trust_scope_label(&gate, &cwd, &HashMap::new()), "off");
}

/// #885: a moved repo (the entry names the old path) matches no entry -> `none`.
#[test]
fn a_moved_repo_matches_no_entry_and_reports_none() {
    let entry_dir = tempfile::tempdir().unwrap();
    let moved_to = tempfile::tempdir().unwrap();
    let mut gate = TrustGateConfig {
        enabled: true,
        ..Default::default()
    };
    let mut entry = build_entry(entry_dir.path(), TrustScope::Full, TrustGrantVia::Config);
    entry.git_remote = Some("git@host:a".into());
    gate.trusted_workspaces.push(entry);
    let cwd = moved_to.path().to_string_lossy().to_string();
    assert_eq!(trust_scope_label(&gate, &cwd, &HashMap::new()), "none");
}

/// #898: cached matched entry produces the exact same trust label without
/// rescanning `trusted_workspaces` twice per project row.
#[test]
fn trust_scope_label_for_entry_matches_pre_resolved_entry_and_shadow_mode() {
    let dir = tempfile::tempdir().unwrap();
    let mut entry = build_entry(dir.path(), TrustScope::ReadOnly, TrustGrantVia::Config);
    entry.git_remote = Some("git@host:repo".into());
    let cwd = entry.canonical_path.clone();

    let mut shadow = TrustGateConfig::default();
    assert_eq!(
        trust_scope_label_for_entry(&shadow, Some(&entry), &HashMap::new()),
        "off"
    );

    shadow.enabled = true;
    let mut remotes = HashMap::new();
    remotes.insert(cwd.clone(), Some("git@host:repo".to_string()));
    assert_eq!(
        trust_scope_label_for_entry(&shadow, Some(&entry), &remotes),
        "read-only"
    );
    remotes.insert(cwd.clone(), Some("git@host:other".to_string()));
    assert_eq!(
        trust_scope_label_for_entry(&shadow, Some(&entry), &remotes),
        "none"
    );
    assert_eq!(trust_scope_label_for_entry(&shadow, None, &remotes), "none");
}

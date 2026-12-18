//! Team trust-gate tests (split from team.rs).
use super::*;
use crate::engine::trust::{TrustGateConfig, TrustGrantVia, TrustScope};
use std::path::Path;

fn enabled_gate() -> TrustGateConfig {
    TrustGateConfig {
        allow_skill_scripts: false,
        enabled: true,
        trusted_workspaces: Vec::new(),
    }
}

#[test]
fn shadow_gate_is_a_spawn_noop() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cfg = TrustGateConfig::default();
    let verdict = gate_team_target(&cfg, tmp.path(), Path::new("/nonexistent-home"));
    assert_eq!(verdict, Ok(engine::trust::TrustScopeStatus::Unchecked));
}

#[test]
fn daemon_home_target_is_exempt_without_evaluation() {
    let tmp = tempfile::TempDir::new().unwrap();
    let verdict = gate_team_target(&enabled_gate(), tmp.path(), tmp.path());
    assert_eq!(verdict, Ok(engine::trust::TrustScopeStatus::Unchecked));
}

#[test]
fn untrusted_spawn_is_refused_with_structured_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    let verdict = gate_team_target(&enabled_gate(), tmp.path(), Path::new("/nonexistent-home"));
    let (message, data) = verdict.expect_err("untrusted spawn must refuse");
    assert!(message.contains("kervan trust add"), "{message}");
    assert_eq!(data["code"], "workspace_untrusted");
    assert_eq!(data["reason"], "new");
    assert_eq!(
        data["canonical_path"],
        engine::trust::canonicalize(tmp.path())
            .to_string_lossy()
            .as_ref()
    );
}

#[test]
fn read_only_trusted_spawn_seeds_read_only_scope() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut gate = enabled_gate();
    gate.trusted_workspaces.push(engine::trust::build_entry(
        tmp.path(),
        TrustScope::ReadOnly,
        TrustGrantVia::Cli,
    ));
    let verdict = gate_team_target(&gate, tmp.path(), Path::new("/nonexistent-home"));
    assert_eq!(
        verdict,
        Ok(engine::trust::TrustScopeStatus::Trusted(
            TrustScope::ReadOnly
        ))
    );
}

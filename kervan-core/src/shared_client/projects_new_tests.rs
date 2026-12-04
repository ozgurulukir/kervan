use super::*;
use crate::engine::projects::ProjectRegistry;
use crate::engine::trust::{build_entry, TrustGateConfig, TrustGrantVia, TrustScope};

fn gate(enabled: bool) -> TrustGateConfig {
    TrustGateConfig {
        enabled,
        ..TrustGateConfig::default()
    }
}

#[tokio::test]
async fn an_untrusted_target_is_refused_before_any_durable_write() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("refused");
    std::fs::create_dir_all(&target).unwrap();
    let registry = ProjectRegistry::new_with_path(dir.path().join("projects.json"));

    let error = create_project_workspace(
        &registry,
        &gate(true),
        &target,
        "refused workspace".to_string(),
        false,
    )
    .await
    .expect_err("an enabled gate must refuse an untrusted target");

    let message = match error {
        ProjectsNewError::Trust(message) => message,
        ProjectsNewError::Other(other) => panic!("expected a trust refusal, got {other}"),
    };
    assert!(message.contains("[trust-deny]"), "{message}");
    assert!(
        registry.list().await.is_empty(),
        "a refused create must not leave a registry entry behind"
    );
    assert!(
        !target.join(".kervan").exists(),
        "a refused create must not scaffold .kervan/ into the refused directory"
    );
}

#[tokio::test]
async fn a_trusted_target_registers_and_scaffolds() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("trusted");
    std::fs::create_dir_all(&target).unwrap();
    let registry = ProjectRegistry::new_with_path(dir.path().join("projects.json"));
    let mut trust = gate(true);
    trust.trusted_workspaces.push(build_entry(
        &target,
        TrustScope::Full,
        TrustGrantVia::Config,
    ));

    let (project, resolved) =
        create_project_workspace(&registry, &trust, &target, "trusted".to_string(), false)
            .await
            .expect("a trusted target is created");

    assert_eq!(project.cwd, resolved.to_string_lossy());
    assert_eq!(registry.list().await.len(), 1);
    assert!(resolved.join(".kervan").join("KERVAN.md").is_file());
    assert!(resolved.join(".kervan").join("mcp.json").is_file());
}

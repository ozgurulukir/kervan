//! skill_catalog_reseed_tests (split from startup.rs).
//! #329: `config reload` / `trust add` / `trust revoke` re-seed the catalog
//! prompt through [`reseed_skill_catalog`], which recomputes it with the
//! same gated loaders startup used. These tests pin the accept/reject
//! boundary of that recompute: a project-scope skill flips from hidden to
//! advertised purely as a function of the gate.
//!
//! Hermetic in scope, not in roots: `build_skill_prompts` scans the real
//! user/plugin roots too, so assertions are made on a unique fixture name
//! only — never on skill counts or prompt shape.

use super::*;
use crate::engine::trust::{build_entry, TrustGateConfig, TrustGrantVia, TrustScope};

/// Unique to this test, so a real `~/.kervan/skills` or plugin root can
/// never accidentally satisfy (or break) the assertion.
const FIXTURE: &str = "reseed-fixture-329";

async fn write_project_fixture(root: &std::path::Path) {
    let dir = root.join(".kervan").join("skills").join(FIXTURE);
    tokio::fs::create_dir_all(&dir).await.unwrap();
    tokio::fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: {FIXTURE}\ndescription: Hermetic fixture for the #329 reseed test.\n---\n\nFixture body.\n"
            ),
        )
        .await
        .unwrap();
}

/// #329 acceptance criterion: after the re-seed the prompt advertises
/// exactly the project-scope skills the (freshly reloaded) gate allows —
/// hidden while the workspace is untrusted, visible once it is trusted.
#[tokio::test]
async fn reseed_advertises_project_skill_only_once_trusted() {
    let tmp = tempfile::tempdir().unwrap();
    write_project_fixture(tmp.path()).await;
    let cwd = tmp.path().to_string_lossy().into_owned();

    // Fail-closed gate, empty registry: the project-scope fixture must not
    // be advertised.
    let untrusted = TrustGateConfig {
        allow_skill_scripts: false,
        enabled: true,
        trusted_workspaces: vec![],
    };
    let (hidden, _lean) = build_skill_prompts(&cwd, false, &untrusted).await;
    assert!(
        !hidden.as_deref().unwrap_or_default().contains(FIXTURE),
        "an untrusted workspace must not advertise its project skill: {hidden:?}"
    );

    // Same recompute, now trusted (`TrustGrantVia::Config` — the path a
    // `trust add` takes): the fixture is advertised.
    let trusted = TrustGateConfig {
        allow_skill_scripts: false,
        enabled: true,
        trusted_workspaces: vec![build_entry(
            tmp.path(),
            TrustScope::ReadOnly,
            TrustGrantVia::Config,
        )],
    };
    let (shown, _lean) = build_skill_prompts(&cwd, false, &trusted).await;
    let shown = shown.expect("a trusted project skill must produce a catalog prompt");
    assert!(
        shown.contains(FIXTURE),
        "a trusted workspace must advertise its project skill: {shown}"
    );
}

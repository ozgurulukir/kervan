//! team_guidance_prompt_tests (split from startup.rs).
use super::{build_team_guidance_prompt, DOMAIN_SKILL_HINTS};

/// All first-party companion skills resolved for the session — the
/// "everything shipped" shape the wording was authored against.
fn all_domain_skills() -> Vec<String> {
    DOMAIN_SKILL_HINTS
        .iter()
        .map(|(name, _)| (*name).to_string())
        .collect()
}

#[test]
fn fleet_bullet_matches_runtime_dispatch_truth() {
    let prompt = build_team_guidance_prompt(&all_domain_skills());
    // #77 landed the stream 0x05 transport: the rubric must advertise the
    // real fail-loud routing and the explicit `fallback_local` opt-in.
    assert!(prompt.contains("fallback_local: true"));
    assert!(prompt.contains("Routing fails loudly"));
    // The Consent Gate is not consulted by the team-dispatch path, and the
    // Federated Meta-Tool proxy is not registered in production — the
    // prompt must not advertise either as an active control.
    assert!(!prompt.contains("Federated Meta-Tools"));
    assert!(!prompt.contains("Consent Gate approval"));
}

/// Post-#219 alignment pass: the CAS/catalog wave (#180/#208/#210/#214 +
/// resumable re-publish) must stay advertised in the rubric. Both ways
/// pinned — each key phrase is REQUIRED to appear and must never drift.
#[test]
fn cas_catalog_bullets_match_runtime_deliverable_truth() {
    let prompt = build_team_guidance_prompt(&all_domain_skills());
    // Deliverables manifest → CAS-verified publication + registration.
    assert!(
        prompt.contains("Declare `deliverables: [\"rel/path\"]`"),
        "the deliverables-manifest bullet must keep its exact invocation shape"
    );
    assert!(prompt.contains("CAS-verified publication + catalog registration"));
    assert!(prompt.contains("sha-anchored and fleet-discoverable via find-by-sha"));
    // Harvest ownership: the harvester writes output_file, never the agent.
    assert!(prompt.contains("NEVER self-author your assigned `output_file` path"));
    assert!(prompt.contains("the harvester writes it from your final message"));
    assert!(prompt.contains("an `ArtifactConflict` warning"));
    // Sha-anchored queries: immutable-bytes staleness exemption.
    assert!(prompt.contains("queryable by content_sha256"));
    assert!(prompt.contains("never go stale-by-content"));
    // Since #223 the sha lookup is also exposed on the CatalogTool
    // surface: the bullet must keep advertising the exact tool-call form.
    assert!(
        prompt.contains("`CatalogTool(action: \"search\", content_sha256: \"<sha256-hex>\")`"),
        "the sha-anchored bullet must keep its CatalogTool invocation shape"
    );
    // The fleet-routing bullet must keep listing the deliverables
    // field alongside node_affinity / required_capabilities, and since
    // #222 it must cover BOTH routes: the team DAG spec AND the inline
    // TeamTool agents list.
    assert!(prompt.contains(
        "and — in the team DAG spec or the inline `TeamTool` agents list — `deliverables`"
    ));
    // The manifest bullet must advertise every route that threads the
    // field (spec file, team object, inline TeamTool agents entries).
    assert!(
            prompt.contains("the `kervan-team` team spec, the `teamSpawnAndRun` team object, or inline `TeamTool` agents entries"),
            "the deliverables-manifest bullet must cover spec, team-object, and inline routes"
        );
    assert!(
        !prompt.contains("on team DAG-spec agents ("),
        "the spec-only restriction must stay lifted"
    );
}

/// #372, branch A — the domain-skills bullet names ONLY the companion
/// skills that resolved this session, in the fixed hint order.
#[test]
fn domain_skills_bullet_names_only_resolved_skills() {
    let resolved = vec![
        "fleet-mesh".to_string(),
        "team-orchestration".to_string(),
        // A resolved skill outside the hint table: advertised by the
        // catalog, never hand-waved at in the rubric.
        "user-authored-skill".to_string(),
    ];
    let prompt = build_team_guidance_prompt(&resolved);

    assert!(
        prompt.contains("**Domain Skills & Modular Guidelines:**"),
        "the bullet must appear when a companion skill resolved"
    );
    assert!(
        prompt.contains("`Skill(skill: \"team-orchestration\")` for multi-stage DAGs"),
        "a resolved companion skill keeps its hand-written phrasing: {prompt}"
    );
    assert!(
        prompt.contains(
            "or `Skill(skill: \"fleet-mesh\")` for distributed multi-host fleet operations."
        ),
        "the last hint is joined with 'or' and terminates the bullet"
    );
    // Hints that did NOT resolve must not be name-dropped.
    assert!(!prompt.contains("team-worktrees"));
    assert!(!prompt.contains("catalog-lineage"));
    assert!(!prompt.contains("user-authored-skill"));
}

/// #372, branch B — nothing resolved (the Windows install that shipped no
/// bundled skills): the bullet is omitted entirely instead of dangling
/// `Skill(skill: ...)` references, and the rest of the rubric is untouched.
#[test]
fn domain_skills_bullet_absent_when_nothing_resolved() {
    for resolved in [
        Vec::new(),
        vec!["some-unrelated-skill".to_string()],
        // A near-miss must not match: the filter is exact-name.
        vec!["team-orchestration-extra".to_string()],
    ] {
        let prompt = build_team_guidance_prompt(&resolved);
        assert!(
            !prompt.contains("Domain Skills"),
            "no bullet when nothing resolved: {resolved:?}"
        );
        assert!(
            !prompt.contains("Skill(skill:"),
            "no dangling Skill reference: {resolved:?}"
        );
        // The unconditional part of the rubric is unaffected.
        assert!(prompt.contains("# Autonomous Teams & Sub-Agent Orchestration"));
        assert!(prompt.contains("fallback_local: true"));
        assert!(prompt.contains("Dynamic Tool Discovery"));
        assert!(!prompt.ends_with('\n'));
    }
}

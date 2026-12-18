//! resolve_session_tests (split from startup.rs).
use super::*;

#[test]
fn main_session_id_is_deterministic_per_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let first = resolve_session_id_in(dir.path(), "/some/project");
    let second = resolve_session_id_in(dir.path(), "/some/project");
    let other = resolve_session_id_in(dir.path(), "/other/project");

    assert_eq!(first, second);
    assert_ne!(first, other);
    assert_eq!(first, format!("{}-main", crate::cwd_hash("/some/project")));
}

#[test]
fn legacy_main_session_is_migrated_forward() {
    use engine::session_persistence::{self, PersistedSession};

    let dir = tempfile::tempdir().unwrap();
    let cwd = "/migrated/project";
    let legacy_id = format!("{}-main", crate::legacy_cwd_hash(cwd));
    let target = format!("{}-main", crate::cwd_hash(cwd));

    // Migration only fires for a recorded session state (it checks the
    // snapshot's cwd), so seed a valid one for the legacy id.
    let state = PersistedSession {
        schema_version: session_persistence::CURRENT_SCHEMA_VERSION,
        session_id: legacy_id.clone(),
        cwd: cwd.to_string(),
        model: "test-model".to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
        last_active: chrono::Utc::now().to_rfc3339(),
        messages: Vec::new(),
        memory_summary: None,
        session_type: session_persistence::SessionType::User,
        parent_id: None,
    };
    session_persistence::persist_session_state(dir.path(), &state).unwrap();
    std::fs::write(
        dir.path().join(format!("{}.jsonl", legacy_id)),
        "seed entry\n",
    )
    .unwrap();

    let resolved = resolve_session_id_in(dir.path(), cwd);
    assert_eq!(resolved, target);
    // The legacy artifacts now live under the modern id.
    assert!(dir.path().join(format!("{}.jsonl", target)).exists());
    assert_eq!(
        session_persistence::load_session_state(dir.path(), &target)
            .unwrap()
            .session_id,
        target
    );
}

#[test]
fn surface_sessions_are_never_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = "/busy/project";
    let hash = crate::cwd_hash(cwd);
    // A gateway surface's transcript is the newest artifact for this cwd.
    std::fs::write(dir.path().join(format!("{}-telegram.jsonl", hash)), "x\n").unwrap();

    let resolved = resolve_session_id_in(dir.path(), cwd);
    assert_eq!(resolved, format!("{}-main", hash));
    // And nothing was read or copied from the surface session.
    assert!(!dir.path().join(format!("{}-main.jsonl", hash)).exists());
}

#[tokio::test]
async fn test_system_prompt_contains_team_guidance() {
    let dir = tempfile::tempdir().unwrap();
    // Seed project skills so discovery is hermetic: discover_skills also
    // scans the real home skills dir, which may legitimately be empty.
    for name in [
        "team-orchestration",
        "team-worktrees",
        "catalog-lineage",
        "fleet-mesh",
        "fix-loop",
        "issue-fix-loop",
        "review-fix-loop",
    ] {
        let skill_dir = dir.path().join(".kervan").join("skills").join(name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name}\n---\n\nBody.\n"),
        )
        .unwrap();
    }
    let (prompt_enabled, lean_prompt, _) = load_prompts_and_memory(
        dir.path().to_str().unwrap(),
        true,
        &engine::trust::TrustGateConfig::default(),
    )
    .await;
    let prompt_str = prompt_enabled.expect("should have prompt when teams enabled");
    assert!(prompt_str.contains("Autonomous Teams & Sub-Agent Orchestration"));
    assert!(prompt_str.contains("TeamTool"));
    assert!(prompt_str.contains("CatalogTool"));
    assert!(prompt_str.contains("UnifiedSearchTool"));
    assert!(prompt_str.contains("Deliverables & Central Catalog"));
    assert!(prompt_str.contains("mode: parallel | sequence | dag"));
    assert!(prompt_str.contains("template: \"software_audit\""));
    assert!(prompt_str.contains("Root-Cause Staleness & Lineage"));
    assert!(prompt_str.contains("ProjectTool"));
    assert!(prompt_str.contains("CronTool"));
    assert!(prompt_str.contains("TaskTool"));
    // The registry name is `Evolve` (issue #184): the prompt must teach
    // the identifier schema-driven invocation actually resolves.
    assert!(prompt_str.contains("Evolve(operation:"));
    assert!(!prompt_str.contains("EvolveTool"));
    // ProjectNoteTool was removed: it appended blindly to <cwd>/KERVAN.md,
    // which the loader can shadow behind .kervan/KERVAN.md, and blind
    // appends have no dedupe, no dates and no size cap. The affordance is
    // preserved by pointing at the instruction files with FileEditTool.
    assert!(!prompt_str.contains("ProjectNoteTool"));
    assert!(prompt_str.contains("AGENTS.md"));
    assert!(prompt_str.contains("KERVAN.md"));
    assert!(prompt_str.contains("FileEditTool"));
    assert!(prompt_str.contains("TodoWriteTool"));
    assert!(prompt_str.contains("ToolSearchTool"));
    assert!(prompt_str.contains("team-orchestration"));
    assert!(prompt_str.contains("team-worktrees"));
    assert!(prompt_str.contains("catalog-lineage"));
    assert!(prompt_str.contains("fleet-mesh"));
    assert!(prompt_str.contains("issue-fix-loop"));
    assert!(prompt_str.contains("review-fix-loop"));
    assert!(prompt_str.contains("shared loop budget + identity contract"));
    assert!(prompt_str
        .contains("`Skill(skill: \"issue-fix-loop\")` for running an issue queue end to end"));
    assert!(prompt_str
        .contains("`Skill(skill: \"review-fix-loop\")` for review rounds on an existing PR"));

    // Lean sub-agent prompt (#141): names-only skills + profile, strictly
    // shorter, and never the team guidance sub-agents cannot act on.
    let lean_str = lean_prompt.expect("lean prompt when skills are discovered");
    assert!(lean_str.contains("(names only)"));
    assert!(!lean_str.contains("Autonomous Teams & Sub-Agent Orchestration"));
    assert!(!lean_str.contains("TeamTool"));
    assert!(lean_str.len() < prompt_str.len());

    let (prompt_disabled, _, _) = load_prompts_and_memory(
        dir.path().to_str().unwrap(),
        false,
        &engine::trust::TrustGateConfig::default(),
    )
    .await;
    if let Some(p) = prompt_disabled {
        assert!(!p.contains("Autonomous Teams & Sub-Agent Orchestration"));
    }
}

/// #321: the fail-closed trust gate keeps untrusted project-scope
/// skills out of both the full and the lean prompt fragment (the
/// default gate is shadow, exercised by the test above).
#[tokio::test]
async fn test_fail_closed_gate_hides_untrusted_project_skills_from_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let skill_dir = dir
        .path()
        .join(".kervan")
        .join("skills")
        .join("untrusted-proj-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: untrusted-proj-skill\ndescription: injected by the repo\n---\n\nBody.\n",
    )
    .unwrap();

    let gate = engine::trust::TrustGateConfig {
        allow_skill_scripts: false,
        enabled: true,
        trusted_workspaces: vec![],
    };
    let (prompt, lean, _) =
        load_prompts_and_memory(dir.path().to_str().unwrap(), true, &gate).await;
    for fragment in [prompt.as_deref(), lean.as_deref()].into_iter().flatten() {
        assert!(
            !fragment.contains("untrusted-proj-skill"),
            "fail-closed gate must hide untrusted project skills from the prompt"
        );
    }
}

#[test]
fn test_home_session_bootstrap() {
    use engine::session_persistence::{self, SessionType};

    let dir = tempfile::tempdir().unwrap();
    let home_cwd = std::path::PathBuf::from("/test/home");

    // First bootstrap creates the session
    let state = bootstrap_home_session_in(dir.path(), &home_cwd, "test-model").unwrap();
    assert_eq!(state.session_id, "home");
    assert_eq!(state.cwd, "/test/home");
    assert_eq!(state.session_type, SessionType::Home);

    let file = dir.path().join("home.json");
    assert!(file.exists());

    let loaded = session_persistence::load_session_state(dir.path(), "home").unwrap();
    assert_eq!(loaded.session_id, "home");
    assert_eq!(loaded.session_type, SessionType::Home);

    // Second bootstrap reuses the existing session without error
    let state2 = bootstrap_home_session_in(dir.path(), &home_cwd, "test-model").unwrap();
    assert_eq!(state2.session_id, "home");
    assert_eq!(state2.session_type, SessionType::Home);

    // Third bootstrap with a different cwd migrates the existing home session cwd
    let migrated_cwd = std::path::PathBuf::from("/test/migrated_workspace");
    let state3 = bootstrap_home_session_in(dir.path(), &migrated_cwd, "test-model").unwrap();
    assert_eq!(state3.session_id, "home");
    assert_eq!(state3.cwd, "/test/migrated_workspace");

    let reloaded = session_persistence::load_session_state(dir.path(), "home").unwrap();
    assert_eq!(reloaded.cwd, "/test/migrated_workspace");
}

#[test]
fn test_orchestrator_prompt_injected_only_in_home() {
    let base = "You are a helpful assistant.";

    // Session "home" receives the dual-persona orchestrator prompt
    let home_prompt = resolve_append_prompt(Some(base), "home").unwrap();
    assert!(home_prompt.contains("Home Base HQ: Personal Assistant & Engineering Director"));
    assert!(home_prompt.contains("Role 1: Trusted Personal Assistant (Direct Execution)"));
    assert!(home_prompt
        .contains("Role 2: Engineering Director & Fleet Orchestrator (Strict Delegation)"));
    assert!(home_prompt.contains("WebSearchTool"));
    assert!(home_prompt.contains("MemoryTool"));
    assert!(home_prompt.contains("UnifiedSearchTool"));
    assert!(home_prompt.contains("CronTool"));
    assert!(home_prompt.contains("TeamTool"));
    assert!(home_prompt.contains("Anti-Over-Delegation Rule"));
    assert!(home_prompt.contains("You are a helpful assistant."));

    // When base is None, "home" still receives the dual-persona prompt
    let home_none_prompt = resolve_append_prompt(None, "home").unwrap();
    assert!(home_none_prompt.contains("Home Base HQ: Personal Assistant & Engineering Director"));
    assert!(home_none_prompt.contains("Role 1: Trusted Personal Assistant"));
    assert!(home_none_prompt.contains("Role 2: Engineering Director & Fleet Orchestrator"));

    // Regular project sessions do not receive orchestrator prompt
    let proj_prompt = resolve_append_prompt(Some(base), "abcd1234-main").unwrap();
    assert!(!proj_prompt.contains("Home Base HQ: Personal Assistant & Engineering Director"));
    assert_eq!(proj_prompt, base);

    let proj_none_prompt = resolve_append_prompt(None, "abcd1234-main");
    assert!(proj_none_prompt.is_none());
}

#[test]
fn test_resolve_append_prompt_with_custom_assistant_persona() {
    let dir = tempfile::tempdir().unwrap();
    let base = "System base instructions.";

    // Without ASSISTANT.md
    let prompt_without = resolve_append_prompt_in(dir.path(), Some(base), "home").unwrap();
    assert!(!prompt_without.contains("Custom Assistant Persona (ASSISTANT.md)"));

    // With ASSISTANT.md
    let assistant_file = dir.path().join("ASSISTANT.md");
    std::fs::write(
        &assistant_file,
        "You are Jarvis, speaking concisely with British humor.\nAlways address the user as Sir.",
    )
    .unwrap();

    let prompt_with = resolve_append_prompt_in(dir.path(), Some(base), "home").unwrap();
    assert!(prompt_with.contains("Home Base HQ: Personal Assistant & Engineering Director"));
    assert!(prompt_with.contains("# Custom Assistant Persona (ASSISTANT.md)"));
    assert!(prompt_with.contains("You are Jarvis, speaking concisely with British humor."));
    assert!(prompt_with.contains("Always address the user as Sir."));
    assert!(prompt_with.contains("System base instructions."));

    // In non-home session, neither Home HQ nor ASSISTANT.md is injected
    let proj_prompt = resolve_append_prompt_in(dir.path(), Some(base), "proj-123").unwrap();
    assert_eq!(proj_prompt, base);
    assert!(!proj_prompt.contains("Jarvis"));
}

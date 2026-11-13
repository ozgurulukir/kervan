#[cfg(test)]
mod tests {
    use super::super::skills::*;
    use crate::engine::trust::{build_entry, TrustGateConfig, TrustGrantVia, TrustScope};
    use crate::mesh::events_feed::EventKind;
    use tempfile::tempdir;
    use tokio::fs;

    /// Write a project-scope skill (`<dir>/.kervan/skills/<name>/SKILL.md`).
    async fn write_project_skill(dir: &std::path::Path, name: &str) {
        let skill_dir = dir.join(".kervan").join("skills").join(name);
        fs::create_dir_all(&skill_dir).await.unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Test skill {name}\n---\n\n# {name}\n"),
        )
        .await
        .unwrap();
    }

    /// Synthesize a scanned entry for the pure gate partitioner.
    fn entry(name: &str, source: &str, path: &str, scope: Scope) -> (SkillInfo, Scope) {
        (
            SkillInfo {
                name: name.to_string(),
                path: path.to_string(),
                source: source.to_string(),
                description: None,
            },
            scope,
        )
    }

    /// Names of the kept skills, sorted, for set-style assertions.
    fn names(skills: &[SkillInfo]) -> Vec<&str> {
        let mut v: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        v.sort_unstable();
        v
    }

    #[tokio::test]
    async fn test_discover_skills_empty() {
        let dir = tempdir().unwrap();
        let skills = discover_skills(dir.path()).await;
        // User-level (~/.kervan) dirs are scanned too, so we cannot assert
        // the whole list is empty. The invariant: an EMPTY project dir
        // contributes zero skills.
        let prefix = dir.path().to_string_lossy().to_string();
        assert!(
            skills.iter().all(|s| !s.path.starts_with(&prefix)),
            "empty project dir produced skills: {:?}",
            skills
        );
    }

    #[tokio::test]
    async fn test_discover_skills_project() {
        let dir = tempdir().unwrap();
        let skills_dir = dir.path().join(".kervan").join("skills");
        fs::create_dir_all(&skills_dir).await.unwrap();

        fs::write(skills_dir.join("test-skill.md"), "Skill content")
            .await
            .unwrap();

        let skills = discover_skills(dir.path()).await;
        let s = skills.iter().find(|s| s.name == "test-skill");
        assert!(s.is_some());
        let sk = s.unwrap();
        assert_eq!(sk.source, "project");
    }

    #[tokio::test]
    async fn test_discover_skills_directory_format() {
        let dir = tempdir().unwrap();
        let skill_dir = dir
            .path()
            .join(".kervan")
            .join("skills")
            .join("team-orchestration");
        fs::create_dir_all(&skill_dir).await.unwrap();

        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: team-orchestration\ndescription: Multi-agent DAG orchestration\n---\n# Guide",
        )
        .await
        .unwrap();

        let skills = discover_skills(dir.path()).await;
        let s = skills.iter().find(|s| s.name == "team-orchestration");
        assert!(s.is_some());
        let sk = s.unwrap();
        assert_eq!(sk.source, "project");
        assert_eq!(
            sk.description.as_deref(),
            Some("Multi-agent DAG orchestration")
        );
    }

    // ---- #321: project-scope trust gate ---------------------------------

    /// Shadow mode (the default: `enabled: false`, empty registry) keeps
    /// project skills fully visible and behaves identically to the legacy
    /// ungated scan; the pure partitioner emits exactly ONE
    /// `workspace.untrusted` audit record per canonical workspace, with the
    /// audit-once dedupe swallowing repeats.
    #[tokio::test]
    async fn gated_shadow_keeps_all() {
        let tmp = tempdir().unwrap();
        write_project_skill(tmp.path(), "shadow-proj").await;

        let gate = TrustGateConfig::default();
        let gated = discover_skills_gated(tmp.path(), Some(&gate)).await;
        assert!(
            gated
                .iter()
                .any(|s| s.name == "shadow-proj" && s.source == "project"),
            "shadow mode must keep project skills visible: {:?}",
            names(&gated)
        );

        // None snapshot == legacy entry point over the same scan.
        let legacy = discover_skills(tmp.path()).await;
        assert_eq!(names(&gated), names(&legacy));

        // The prompt builder keeps advertising the skill in shadow mode.
        let prompt = load_skills_for_prompt_gated(tmp.path(), Some(&gate))
            .await
            .expect("shadow prompt must list skills");
        assert!(prompt.contains("shadow-proj"));

        // Audit pinning (fresh cwd so the dedupe key is untouched): exactly
        // one `workspace.untrusted` record on first sight, none on repeat.
        let tmp2 = tempdir().unwrap();
        let scoped = vec![entry(
            "proj-a",
            "project",
            "/ws/.kervan/skills/proj-a/SKILL.md",
            Scope::Project,
        )];
        let (kept, events) = apply_project_trust_gate(scoped.clone(), &gate, tmp2.path());
        assert_eq!(names(&kept), vec!["proj-a"]);
        assert_eq!(events.len(), 1, "first shadow pass must audit once");
        assert_eq!(events[0].kind, EventKind::WorkspaceUntrusted);
        let (kept2, events2) = apply_project_trust_gate(scoped, &gate, tmp2.path());
        assert_eq!(names(&kept2), vec!["proj-a"]);
        assert!(events2.is_empty(), "audit-once must dedupe repeats");
    }

    /// Fail-closed mode (`enabled: true`) hides project-scope skills from
    /// discovery and from the prompt — the skill name and its path must not
    /// leak anywhere.
    #[tokio::test]
    async fn gated_failclosed_hides_project_skills() {
        let tmp = tempdir().unwrap();
        write_project_skill(tmp.path(), "failclosed-proj").await;

        let gate = TrustGateConfig {
            enabled: true,
            trusted_workspaces: vec![],
        };
        let gated = discover_skills_gated(tmp.path(), Some(&gate)).await;
        assert!(
            gated.iter().all(|s| s.name != "failclosed-proj"),
            "fail-closed must hide untrusted project skills: {:?}",
            names(&gated)
        );

        let prompt = load_skills_for_prompt_gated(tmp.path(), Some(&gate)).await;
        match prompt {
            None => {} // nothing left to advertise at all
            Some(p) => {
                assert!(!p.contains("failclosed-proj"), "name leaked into prompt");
                assert!(!p.contains("SKILL.md"), "path leaked into prompt");
            }
        }
    }

    /// User-scope skills are NEVER gated: even with the gate enabled and the
    /// workspace untrusted, a user skill survives while the project skill is
    /// dropped with one `trust.blocked` record — and the blocked audit is
    /// emitted once per (workspace, skill) per process.
    #[tokio::test]
    async fn gated_user_scope_never_gated() {
        let tmp = tempdir().unwrap();
        let gate = TrustGateConfig {
            enabled: true,
            trusted_workspaces: vec![],
        };
        let scoped = vec![
            entry(
                "proj-b",
                "project",
                "/ws/.kervan/skills/proj-b/SKILL.md",
                Scope::Project,
            ),
            entry(
                "user-a",
                "user",
                "/home/op/.kervan/skills/user-a/SKILL.md",
                Scope::User,
            ),
        ];

        let (kept, events) = apply_project_trust_gate(scoped.clone(), &gate, tmp.path());
        assert_eq!(
            names(&kept),
            vec!["user-a"],
            "only the user-scope skill may survive"
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::TrustBlocked);
        assert!(events[0]
            .extra
            .iter()
            .any(|(k, v)| k == "skill" && v == &serde_json::json!("proj-b")));

        // Repeat pass: still kept, but audit-once dedupes the record.
        let (kept2, events2) = apply_project_trust_gate(scoped, &gate, tmp.path());
        assert_eq!(names(&kept2), vec!["user-a"]);
        assert!(events2.is_empty(), "blocked audit must not repeat");
    }

    /// Trusted workspace (read-only suffices — loading a skill is a read):
    /// project skills stay visible and the gate stays silent — zero audit
    /// records, in shadow AND fail-closed mode.
    #[tokio::test]
    async fn gated_trusted_readonly_keeps_project_skills() {
        let tmp = tempdir().unwrap();
        write_project_skill(tmp.path(), "trusted-proj").await;

        let trusted = TrustGateConfig {
            enabled: true,
            trusted_workspaces: vec![build_entry(
                tmp.path(),
                TrustScope::ReadOnly,
                TrustGrantVia::Cli,
            )],
        };
        let gated = discover_skills_gated(tmp.path(), Some(&trusted)).await;
        assert!(
            gated.iter().any(|s| s.name == "trusted-proj"),
            "read-only trust must keep project skills: {:?}",
            names(&gated)
        );

        let scoped = vec![entry(
            "proj-c",
            "project",
            "/ws/.kervan/skills/proj-c/SKILL.md",
            Scope::Project,
        )];
        let (kept, events) = apply_project_trust_gate(scoped, &trusted, tmp.path());
        assert_eq!(names(&kept), vec!["proj-c"]);
        assert!(events.is_empty(), "trusted workspace must not be audited");
    }
}

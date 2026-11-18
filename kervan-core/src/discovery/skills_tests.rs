#[cfg(test)]
mod tests {
    use super::super::skills::*;
    use super::super::UserHomes;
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
                origin: ORIGIN_KERVAN.to_string(),
            },
            scope,
        )
    }

    /// Sorted names of kept `(SkillInfo, Scope)` tuples.
    fn tuple_names(kept: &[(SkillInfo, Scope)]) -> Vec<&str> {
        let mut v: Vec<&str> = kept.iter().map(|(s, _)| s.name.as_str()).collect();
        v.sort_unstable();
        v
    }

    /// Strip the [`Scope`] tag so tests read plain `SkillInfo` fields.
    fn plain(v: Vec<(SkillInfo, Scope)>) -> Vec<SkillInfo> {
        v.into_iter().map(|(s, _)| s).collect()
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
            allow_skill_scripts: false,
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
                // The project skill's PATH must not leak either — assert on
                // the skill's own path segments, NOT the bare string
                // "SKILL.md": #322 scans the user-scope ~/.agents/skills
                // root, and a real machine skill there (e.g. a
                // skill-authoring skill) may legitimately mention
                // "SKILL.md" in its description. User scope is never
                // gated, so that text is advertised content, not a leak;
                // the tempdir prefix can never legitimately appear.
                assert!(
                    !p.contains("failclosed-proj/SKILL.md"),
                    "directory-format path leaked into prompt"
                );
                let prefix = tmp.path().to_string_lossy().into_owned();
                assert!(
                    !p.contains(prefix.as_str()),
                    "project path leaked into prompt: {}",
                    p
                );
            }
        }
    }

    /// #322 regression (hermetic, via the `_with_home` seam): under
    /// fail-closed the project skill's name AND path are hidden from the
    /// prompt while a USER-scope skill whose description mentions
    /// "SKILL.md" stays advertised. This is the exact shape that made the
    /// old blanket `!prompt.contains("SKILL.md")` assert environment-
    /// coupled: real `~/.agents` skills may describe themselves with that
    /// string, and user scope is never gated.
    #[tokio::test]
    async fn failclosed_hides_project_path_but_user_descriptions_survive() {
        let tmp = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_project_skill(tmp.path(), "leak-proj").await;
        let user_dir = home
            .path()
            .join(".agents")
            .join("skills")
            .join("skill-author");
        fs::create_dir_all(&user_dir).await.unwrap();
        fs::write(
            user_dir.join("SKILL.md"),
            "---\nname: skill-author\ndescription: Author a SKILL.md per the agentskills.io spec.\n---\n\n# skill-author\n",
        )
        .await
        .unwrap();

        let gate = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![],
        };
        let prompt =
            load_skills_for_prompt_gated_with_home(tmp.path(), Some(&gate), Some(home.path()))
                .await
                .expect("user-scope skill must keep the prompt alive");

        assert!(
            prompt.contains("skill-author"),
            "user-scope skill must be advertised: {}",
            prompt
        );
        assert!(
            prompt.contains("SKILL.md"),
            "user-scope description text must survive gating: {}",
            prompt
        );
        assert!(!prompt.contains("leak-proj"), "project name leaked");
        let prefix = tmp.path().to_string_lossy().into_owned();
        assert!(
            !prompt.contains(prefix.as_str()),
            "project path leaked into prompt: {}",
            prompt
        );
    }

    /// #322 regression (hermetic): dedupe runs BEFORE the gate, so when the
    /// precedence-winning project entry is gate-blocked the name stays
    /// hidden entirely — the shadowed user copy is NOT resurrected into the
    /// prompt ("gate-blocked winner stays winner").
    #[tokio::test]
    async fn failclosed_dedupe_blocked_winner_keeps_user_copy_hidden() {
        let tmp = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_project_skill(tmp.path(), "duel-gate").await; // precedence winner
        write_user_skill(home.path(), true, "duel-gate").await; // shadowed loser

        let gate = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![],
        };
        let prompt =
            load_skills_for_prompt_gated_with_home(tmp.path(), Some(&gate), Some(home.path()))
                .await;
        match prompt {
            None => {} // no surviving skills at all
            Some(p) => {
                assert!(
                    !p.contains("duel-gate"),
                    "gate-blocked winner must stay winner (no user-copy resurrection): {}",
                    p
                );
            }
        }

        // Shadow mode (gate present but disabled): #460 finding 3 — an
        // untrusted workspace's project copy must NOT silently replace the
        // user's same-named trusted skill. User scope wins the dedupe
        // (exactly one entry, the user copy); the dropped project entry
        // keeps a shadow diagnostic.
        let shadow_gate = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: false,
            trusted_workspaces: vec![],
        };
        let skills =
            discover_skills_gated_with_home(tmp.path(), Some(&shadow_gate), Some(home.path()))
                .await;
        let duel: Vec<_> = skills.iter().filter(|s| s.name == "duel-gate").collect();
        assert_eq!(duel.len(), 1, "one entry per name: {:?}", duel);
        assert_eq!(
            duel[0].source, "user",
            "in shadow mode the user copy wins the collision (#460)"
        );
    }

    /// User-scope skills are NEVER gated: even with the gate enabled and the
    /// workspace untrusted, a user skill survives while the project skill is
    /// dropped with one `trust.blocked` record — and the blocked audit is
    /// emitted once per (workspace, skill) per process.
    #[tokio::test]
    async fn gated_user_scope_never_gated() {
        let tmp = tempdir().unwrap();
        let gate = TrustGateConfig {
            allow_skill_scripts: false,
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
            allow_skill_scripts: false,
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

    // ---- #322: .agents/skills/ cross-client discovery ----

    /// Write a cross-client project-scope skill
    /// (`<dir>/.agents/skills/<name>/SKILL.md`).
    async fn write_project_agents_skill(dir: &std::path::Path, name: &str) {
        let skill_dir = dir.join(".agents").join("skills").join(name);
        fs::create_dir_all(&skill_dir).await.unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Cross-client skill {name}\n---\n\n# {name}\n"),
        )
        .await
        .unwrap();
    }

    /// Write a user-scope skill under an explicit fake home
    /// (`agents = false` → `.kervan`, `agents = true` → `.agents`).
    async fn write_user_skill(home: &std::path::Path, agents: bool, name: &str) {
        let root = if agents { ".agents" } else { ".kervan" };
        let skill_dir = home.join(root).join("skills").join(name);
        fs::create_dir_all(&skill_dir).await.unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: User skill {name}\n---\n\n# {name}\n"),
        )
        .await
        .unwrap();
    }

    /// A skill authored for another client under `.agents/skills/` shows
    /// up in the catalog with Project scope and the `agents` origin tag.
    #[tokio::test]
    async fn agents_project_scope_discovered_with_origin_tag() {
        let tmp = tempdir().unwrap();
        write_project_agents_skill(tmp.path(), "cross-client-skill").await;

        let skills = discover_skills(tmp.path()).await;
        let s = skills
            .iter()
            .find(|s| s.name == "cross-client-skill")
            .expect("cross-client skill must be discovered");
        assert_eq!(s.source, "project");
        assert_eq!(s.origin, ORIGIN_AGENTS);
        assert!(
            s.path.contains(".agents"),
            "path must live under .agents: {}",
            s.path
        );
    }

    /// User-scope `~/.agents/skills/` is scanned too, tagged `user` +
    /// `agents` — hermetic via the explicit-home seam (no process-global
    /// HOME mutation).
    #[tokio::test]
    async fn agents_user_scope_discovered_with_explicit_home() {
        let tmp = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_user_skill(home.path(), true, "user-agents-dir").await;
        let flat_root = home.path().join(".kervan").join("skills");
        fs::create_dir_all(&flat_root).await.unwrap();
        fs::write(flat_root.join("user-native-flat.md"), "# Flat")
            .await
            .unwrap();

        let skills = plain(discover_skills_scoped_with_home(tmp.path(), Some(home.path())).await);
        let s = skills
            .iter()
            .find(|s| s.name == "user-agents-dir")
            .expect("user .agents skill must be discovered");
        assert_eq!(s.source, "user");
        assert_eq!(s.origin, ORIGIN_AGENTS);

        let flat = skills
            .iter()
            .find(|s| s.name == "user-native-flat")
            .expect("user native flat skill must be discovered");
        assert_eq!(flat.source, "user");
        assert_eq!(flat.origin, ORIGIN_KERVAN);
    }

    /// Full precedence chain: project/.kervan > project/.agents >
    /// ~/.kervan > ~/.agents (the brand-home root of #371 collapses into
    /// `~/.kervan` when `KERVAN_HOME` is unset) — exactly one winner survives
    /// per name and it is the highest-precedence root still present.
    #[tokio::test]
    async fn precedence_matrix_native_beats_agents_project_beats_user() {
        let tmp = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_project_skill(tmp.path(), "duel").await;
        write_project_agents_skill(tmp.path(), "duel").await;
        write_user_skill(home.path(), false, "duel").await;
        write_user_skill(home.path(), true, "duel").await;

        // 1) project-native wins over everything; dedupe keeps one entry.
        let skills = plain(discover_skills_scoped_with_home(tmp.path(), Some(home.path())).await);
        let winners: Vec<_> = skills.iter().filter(|s| s.name == "duel").collect();
        assert_eq!(
            winners.len(),
            1,
            "first-wins dedupe keeps exactly one: {:?}",
            winners.iter().map(|s| &s.path).collect::<Vec<_>>()
        );
        assert_eq!(winners[0].origin, ORIGIN_KERVAN);
        assert!(winners[0].path.contains(".kervan"));

        // 2) drop the native copy → the project cross-client copy wins.
        fs::remove_dir_all(tmp.path().join(".kervan").join("skills").join("duel"))
            .await
            .unwrap();
        let skills = plain(discover_skills_scoped_with_home(tmp.path(), Some(home.path())).await);
        let winner = skills.iter().find(|s| s.name == "duel").unwrap();
        assert_eq!(winner.origin, ORIGIN_AGENTS);
        assert!(winner.path.contains(".agents"));
        assert_eq!(winner.source, "project");

        // 3) drop the project copies → user-native wins.
        fs::remove_dir_all(tmp.path().join(".agents").join("skills").join("duel"))
            .await
            .unwrap();
        let skills = plain(discover_skills_scoped_with_home(tmp.path(), Some(home.path())).await);
        let winner = skills.iter().find(|s| s.name == "duel").unwrap();
        assert_eq!(winner.origin, ORIGIN_KERVAN);
        assert_eq!(winner.source, "user");

        // 4) only the user cross-client copy left.
        fs::remove_dir_all(home.path().join(".kervan").join("skills").join("duel"))
            .await
            .unwrap();
        let skills = plain(discover_skills_scoped_with_home(tmp.path(), Some(home.path())).await);
        let winner = skills.iter().find(|s| s.name == "duel").unwrap();
        assert_eq!(winner.origin, ORIGIN_AGENTS);
        assert_eq!(winner.source, "user");
    }

    /// First-wins dedupe is deterministic and reports every shadowed path
    /// (the eprintln warning inputs) in scan order.
    #[test]
    fn dedupe_first_wins_is_deterministic_and_reports_shadowed() {
        let mut scoped = Vec::new();
        for (name, source, path, scope) in [
            (
                "duel",
                "project",
                "/ws/.kervan/skills/duel/SKILL.md",
                Scope::Project,
            ),
            (
                "duel",
                "project",
                "/ws/.agents/skills/duel/SKILL.md",
                Scope::Project,
            ),
            (
                "duel",
                "user",
                "/home/op/.kervan/skills/duel/SKILL.md",
                Scope::User,
            ),
            (
                "unique",
                "user",
                "/home/op/.agents/skills/unique/SKILL.md",
                Scope::User,
            ),
        ] {
            let mut e = entry(name, source, path, scope);
            if path.contains("/.agents/") {
                e.0.origin = ORIGIN_AGENTS.to_string();
            }
            scoped.push(e);
        }

        let (kept, shadowed) = partition_first_wins(scoped.clone());
        assert_eq!(tuple_names(&kept), vec!["duel", "unique"]);
        assert_eq!(
            shadowed.len(),
            2,
            "both later duel copies must be reported as shadowed"
        );
        assert!(
            shadowed[0].path.contains(".agents"),
            "shadow order follows scan order: {:?}",
            shadowed.iter().map(|s| &s.path).collect::<Vec<_>>()
        );
        assert!(shadowed[1].path.contains("/home/op/.kervan"));

        // Determinism: identical input → identical output, twice over.
        let (kept2, shadowed2) = partition_first_wins(scoped);
        assert_eq!(tuple_names(&kept), tuple_names(&kept2));
        assert_eq!(shadowed[0].path, shadowed2[0].path);
        assert_eq!(shadowed[1].path, shadowed2[1].path);
    }

    /// Plugin entries keep the historical NO-dedupe behavior: a same-name
    /// plugin skill stays listed alongside the personal skill (#322
    /// compatibility constraint).
    #[tokio::test]
    async fn plugin_entries_keep_no_dedupe() {
        let tmp = tempdir().unwrap();
        write_project_skill(tmp.path(), "dupe-x").await;
        let plug_dir = tmp
            .path()
            .join(".kervan")
            .join("plugins")
            .join("my-plugin")
            .join("skills")
            .join("dupe-x");
        fs::create_dir_all(&plug_dir).await.unwrap();
        fs::write(
            plug_dir.join("SKILL.md"),
            "---\nname: dupe-x\ndescription: Plugin copy\n---\n\n# dupe-x\n",
        )
        .await
        .unwrap();

        let skills = discover_skills(tmp.path()).await;
        let dupes: Vec<_> = skills.iter().filter(|s| s.name == "dupe-x").collect();
        assert_eq!(
            dupes.len(),
            2,
            "plugin entries must not be deduped: {:?}",
            dupes.iter().map(|s| &s.source).collect::<Vec<_>>()
        );
        assert!(dupes.iter().any(|s| s.source == "project"));
        assert!(dupes.iter().any(|s| s.source == "plugin:my-plugin"));
        assert_eq!(
            dupes
                .iter()
                .find(|s| s.source == "plugin:my-plugin")
                .unwrap()
                .origin,
            ORIGIN_KERVAN
        );
    }

    /// `#[serde(default)]` keeps deserializing payloads that predate the
    /// origin field (IPC/catalog compat).
    #[test]
    fn origin_field_serde_default_keeps_ipc_compat() {
        let legacy = r#"{"name":"old","path":"/x/SKILL.md","source":"project","description":null}"#;
        let info: SkillInfo = serde_json::from_str(legacy).expect("legacy payload must parse");
        assert_eq!(info.name, "old");
        assert_eq!(info.origin, "", "missing origin deserializes empty");
    }

    // ---- #323: real frontmatter parsing + lenient validation ------------

    /// Write a SKILL.md with arbitrary frontmatter content in a project
    /// dir-format skill directory.
    async fn write_dir_skill_raw(dir: &std::path::Path, name: &str, content: &str) {
        let skill_dir = dir.join(".kervan").join("skills").join(name);
        fs::create_dir_all(&skill_dir).await.unwrap();
        fs::write(skill_dir.join("SKILL.md"), content)
            .await
            .unwrap();
    }

    /// Names of skills discovered in `dir`'s project scope (hermetic seam:
    /// user home = an empty tempdir so the real `~/.kervan`/`~/.agents`
    /// skills on this machine never leak into assertions).
    async fn project_skill_names(dir: &std::path::Path, home: &std::path::Path) -> Vec<String> {
        discover_skills_gated_with_home(dir, None, Some(home))
            .await
            .into_iter()
            .map(|s| s.name)
            .collect()
    }

    #[tokio::test]
    async fn dir_format_missing_description_is_skipped() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "no-desc-skill",
            "---\nname: no-desc-skill\n---\n# Body only\n",
        )
        .await;

        let names = project_skill_names(dir.path(), home.path()).await;
        assert!(
            !names.contains(&"no-desc-skill".to_string()),
            "missing-description dir skill must be skipped: {names:?}"
        );
    }

    #[tokio::test]
    async fn dir_format_empty_description_is_skipped() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "empty-desc",
            "---\nname: empty-desc\ndescription: \"\"\n---\nbody\n",
        )
        .await;
        let names = project_skill_names(dir.path(), home.path()).await;
        assert!(!names.contains(&"empty-desc".to_string()));
    }

    #[tokio::test]
    async fn dir_format_no_frontmatter_is_skipped() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "no-fm-skill",
            "# Just markdown, no frontmatter\nbody\n",
        )
        .await;
        let names = project_skill_names(dir.path(), home.path()).await;
        assert!(
            !names.contains(&"no-fm-skill".to_string()),
            "no-frontmatter dir skill must be skipped: {names:?}"
        );
    }

    #[tokio::test]
    async fn dir_format_unterminated_frontmatter_still_parses_leniently() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "unclosed",
            "---\nname: unclosed\ndescription: forgot the closing delimiter\n",
        )
        .await;
        let names = project_skill_names(dir.path(), home.path()).await;
        assert!(
            names.contains(&"unclosed".to_string()),
            "unterminated frontmatter is leniently recovered: {names:?}"
        );
    }

    #[tokio::test]
    async fn dir_format_unquoted_colon_description_regression_guard() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "colon-skill",
            "---\nname: colon-skill\ndescription: Use when: doing X: seriously\n---\nbody\n",
        )
        .await;
        let skills = discover_skills_gated_with_home(dir.path(), None, Some(home.path())).await;
        let s = skills
            .iter()
            .find(|s| s.name == "colon-skill")
            .expect("must load");
        assert_eq!(
            s.description.as_deref(),
            Some("Use when: doing X: seriously")
        );
    }

    #[tokio::test]
    async fn dir_format_block_scalar_description_loads() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "block-scalar",
            "---\nname: block-scalar\ndescription: >\n  folded first\n  folded second\n---\nbody\n",
        )
        .await;
        let skills = discover_skills_gated_with_home(dir.path(), None, Some(home.path())).await;
        let s = skills
            .iter()
            .find(|s| s.name == "block-scalar")
            .expect("block-scalar description must load");
        assert_eq!(s.description.as_deref(), Some("folded first folded second"));
    }

    /// Repo fixture style (#323 tripwire): description-only frontmatter,
    /// no `name:` — must keep loading under the directory name.
    #[tokio::test]
    async fn dir_format_description_only_falls_back_to_dirname() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "test-skill",
            "---\ndescription: Test skill for unit tests\n---\n\n# Test Skill\n",
        )
        .await;
        let skills = discover_skills_gated_with_home(dir.path(), None, Some(home.path())).await;
        let s = skills
            .iter()
            .find(|s| s.name == "test-skill")
            .expect("description-only fixture must load via dirname fallback");
        assert_eq!(s.description.as_deref(), Some("Test skill for unit tests"));
    }

    #[tokio::test]
    async fn frontmatter_name_wins_over_dirname() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        // Frontmatter name ≠ dirname: warn (stderr) + LOAD under the
        // frontmatter name (the issue-mandated preference).
        write_dir_skill_raw(
            dir.path(),
            "dir-name",
            "---\nname: fm-name\ndescription: mismatched but loadable\n---\nbody\n",
        )
        .await;
        let names = project_skill_names(dir.path(), home.path()).await;
        assert!(
            names.contains(&"fm-name".to_string()),
            "frontmatter name must win: {names:?}"
        );
        assert!(!names.contains(&"dir-name".to_string()));
    }

    #[tokio::test]
    async fn overlong_and_invalid_frontmatter_names_warn_but_load() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "overlong",
            &format!(
                "---\nname: {}\ndescription: overlong but loads\n---\nbody\n",
                "a".repeat(80)
            ),
        )
        .await;
        write_dir_skill_raw(
            dir.path(),
            "invalid-chars",
            "---\nname: Bad_Name\ndescription: invalid charset but loads\n---\nbody\n",
        )
        .await;
        let names = project_skill_names(dir.path(), home.path()).await;
        assert_eq!(names.iter().filter(|n| *n == &"a".repeat(80)).count(), 1);
        assert!(names.contains(&"Bad_Name".to_string()));
    }

    #[tokio::test]
    async fn empty_frontmatter_name_falls_back_to_dirname() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "fallback-name",
            "---\nname: \"\"\ndescription: empty name falls back\n---\nbody\n",
        )
        .await;
        let names = project_skill_names(dir.path(), home.path()).await;
        assert!(names.contains(&"fallback-name".to_string()));
    }

    /// Flat kervan-native files keep the legacy fallback: no frontmatter →
    /// body fallback description; missing → still listed (the "(no
    /// description)" render stays for flat files only).
    #[tokio::test]
    async fn flat_file_legacy_body_fallback_is_kept() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        let skills_dir = dir.path().join(".kervan").join("skills");
        fs::create_dir_all(&skills_dir).await.unwrap();
        fs::write(
            skills_dir.join("legacy-flat.md"),
            "First body line acts as the description.\n\nMore body.\n",
        )
        .await
        .unwrap();
        fs::write(skills_dir.join("no-desc-flat.md"), "   \n")
            .await
            .unwrap();

        let skills = discover_skills_gated_with_home(dir.path(), None, Some(home.path())).await;
        let legacy = skills
            .iter()
            .find(|s| s.name == "legacy-flat")
            .expect("flat legacy fallback kept");
        assert_eq!(
            legacy.description.as_deref(),
            Some("First body line acts as the description.")
        );
        let no_desc = skills
            .iter()
            .find(|s| s.name == "no-desc-flat")
            .expect("flat file without description still lists");
        assert_eq!(no_desc.description, None);
    }

    #[tokio::test]
    async fn overlong_description_is_truncated_not_skipped() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        let long_desc = "d".repeat(2000);
        write_dir_skill_raw(
            dir.path(),
            "long-desc",
            &format!("---\nname: long-desc\ndescription: {long_desc}\n---\nbody\n"),
        )
        .await;
        let skills = discover_skills_gated_with_home(dir.path(), None, Some(home.path())).await;
        let s = skills
            .iter()
            .find(|s| s.name == "long-desc")
            .expect("overlong description must truncate, never skip");
        assert_eq!(
            s.description
                .as_deref()
                .map(str::chars)
                .map(Iterator::count),
            Some(1024)
        );
    }

    /// The real repo fixture skills (include_str!'d by skill_tool tests)
    /// must survive the new validation: fable5-buff uses a `>` block
    /// scalar description — pinned here against a copy of its header.
    #[tokio::test]
    async fn repo_fixture_block_scalar_style_still_loads() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "fable5-buff",
            "---\nname: fable5-buff\ndescription: >\n  SUPERCHARGED reasoning mode. Triggers when the user wants expert-level, \n  deeply-analyzed, comprehensive answers.\n---\n# body\n",
        )
        .await;
        let skills = discover_skills_gated_with_home(dir.path(), None, Some(home.path())).await;
        let s = skills
            .iter()
            .find(|s| s.name == "fable5-buff")
            .expect("repo block-scalar fixture style must load");
        assert!(s
            .description
            .as_deref()
            .unwrap()
            .starts_with("SUPERCHARGED"));
        assert!(!s.description.as_deref().unwrap().contains('\n'));
    }

    // ---- #333: structured skill diagnostics -----------------------------

    fn skip_codes(diag: &SkillDiagnostics) -> Vec<&'static str> {
        diag.skipped.iter().map(|s| s.reason.code()).collect()
    }

    /// (a) Directory-format skill with no parseable frontmatter → skipped
    /// with `NoFrontmatter`, and never loaded.
    #[tokio::test]
    async fn diagnostics_no_frontmatter_is_collected() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "diag-nofm-unique",
            "# just a heading, no frontmatter block\n\nbody\n",
        )
        .await;

        let diag = discover_skills_diagnostic_with_home(dir.path(), None, Some(home.path())).await;

        assert!(!diag.loaded.iter().any(|s| s.name == "diag-nofm-unique"));
        let entry = diag
            .skipped
            .iter()
            .find(|s| s.name_hint.as_deref() == Some("diag-nofm-unique"))
            .expect("skip recorded for the frontmatterless skill");
        assert_eq!(entry.reason, SkipReason::NoFrontmatter);
        assert!(entry.path.ends_with("SKILL.md"));
        // The root it came from is recorded, so the view can group it.
        assert_eq!(
            diag.root_for(&entry.path).map(|r| r.source.as_str()),
            Some("project")
        );
        assert_eq!(diag.count("no_frontmatter"), 1);
    }

    /// (b) Frontmatter without a description → `MissingDescription`.
    #[tokio::test]
    async fn diagnostics_missing_description_is_collected() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "diag-nodesc-unique",
            "---\nname: diag-nodesc-unique\n---\n\n# body\n",
        )
        .await;

        let diag = discover_skills_diagnostic_with_home(dir.path(), None, Some(home.path())).await;

        let entry = diag
            .skipped
            .iter()
            .find(|s| s.name_hint.as_deref() == Some("diag-nodesc-unique"))
            .expect("skip recorded for the descriptionless skill");
        assert_eq!(entry.reason, SkipReason::MissingDescription);
        assert!(diag.loaded.iter().all(|s| s.name != "diag-nodesc-unique"));
    }

    /// (c) Precedence collision → the LOSING entry is recorded as
    /// `ShadowedByPrecedence` naming the winning path; the winner loads.
    #[tokio::test]
    async fn diagnostics_precedence_shadow_records_winner() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        // Winner: project/.kervan/skills (highest precedence).
        write_dir_skill_raw(
            dir.path(),
            "diag-duel-unique",
            "---\nname: diag-duel-unique\ndescription: project winner\n---\n# body\n",
        )
        .await;
        // Loser: project/.agents/skills (same flat root precedence chain).
        let agents = dir
            .path()
            .join(".agents")
            .join("skills")
            .join("diag-duel-unique");
        fs::create_dir_all(&agents).await.unwrap();
        fs::write(
            agents.join("SKILL.md"),
            "---\nname: diag-duel-unique\ndescription: agents loser\n---\n# body\n",
        )
        .await
        .unwrap();

        let diag = discover_skills_diagnostic_with_home(dir.path(), None, Some(home.path())).await;

        let winners: Vec<_> = diag
            .loaded
            .iter()
            .filter(|s| s.name == "diag-duel-unique")
            .collect();
        assert_eq!(
            winners.len(),
            1,
            "exactly one copy loads: {:?}",
            diag.loaded
        );
        assert!(
            winners[0].path.contains(".kervan"),
            "the kervan-native root wins: {}",
            winners[0].path
        );

        let shadowed = diag
            .skipped
            .iter()
            .find(|s| s.name_hint.as_deref() == Some("diag-duel-unique"))
            .expect("shadowed loser recorded");
        match &shadowed.reason {
            SkipReason::ShadowedByPrecedence { by } => {
                assert_eq!(by.to_string_lossy(), winners[0].path);
            }
            other => panic!("expected ShadowedByPrecedence, got {other:?}"),
        }
    }

    /// (d) Fail-closed trust gate → the hidden project skill is recorded as
    /// `TrustHidden` carrying the workspace digest, and user scope is not.
    #[tokio::test]
    async fn diagnostics_failclosed_records_trust_hidden() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "diag-hidden-unique",
            "---\nname: diag-hidden-unique\ndescription: project skill\n---\n# body\n",
        )
        .await;
        let gate = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: Vec::new(), // workspace deliberately untrusted
        };

        let diag =
            discover_skills_diagnostic_with_home(dir.path(), Some(&gate), Some(home.path())).await;

        assert!(
            diag.loaded.iter().all(|s| s.name != "diag-hidden-unique"),
            "fail-closed hides the project skill: {:?}",
            diag.loaded
        );
        let hidden = diag
            .skipped
            .iter()
            .find(|s| s.name_hint.as_deref() == Some("diag-hidden-unique"))
            .expect("hidden skill recorded");
        match &hidden.reason {
            SkipReason::TrustHidden { workspace_sha } => {
                assert_eq!(
                    *workspace_sha,
                    crate::engine::trust::path_sha256(&crate::engine::trust::canonicalize(
                        dir.path()
                    ))
                );
            }
            other => panic!("expected TrustHidden, got {other:?}"),
        }
        assert_eq!(diag.count("trust_hidden"), 1);
    }

    /// (e) JSON shape: reason tags are stable machine tokens, and the
    /// parametrized variants carry their payload.
    #[test]
    fn diagnostics_skip_reason_json_tags_are_stable() {
        let plain = serde_json::to_value(SkipReason::NoFrontmatter).unwrap();
        assert_eq!(plain["kind"], "no_frontmatter");
        let missing = serde_json::to_value(SkipReason::MissingDescription).unwrap();
        assert_eq!(missing["kind"], "missing_description");
        let shadowed = serde_json::to_value(SkipReason::ShadowedByPrecedence {
            by: std::path::PathBuf::from("/ws/a/SKILL.md"),
        })
        .unwrap();
        assert_eq!(shadowed["kind"], "shadowed_by_precedence");
        assert_eq!(shadowed["by"], "/ws/a/SKILL.md");
        let hidden = serde_json::to_value(SkipReason::TrustHidden {
            workspace_sha: "deadbeef".into(),
        })
        .unwrap();
        assert_eq!(hidden["kind"], "trust_hidden");
        assert_eq!(hidden["workspace_sha"], "deadbeef");

        // Round-trips (IPC/catalog consumers may deserialize the snapshot).
        let original = SkipReason::TrustHidden {
            workspace_sha: "deadbeef".into(),
        };
        let back: SkipReason = serde_json::from_value(hidden).unwrap();
        assert_eq!(back, original);
    }

    /// Diagnostics must not change discovery: the loaded set is identical
    /// to the plain gated scan on the same tree, skips included.
    #[tokio::test]
    async fn diagnostics_loaded_matches_plain_discovery() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_project_skill(dir.path(), "diag-parity-unique").await;
        write_dir_skill_raw(dir.path(), "diag-parity-broken", "# no frontmatter here\n").await;

        let plain = discover_skills_gated_with_home(dir.path(), None, Some(home.path())).await;
        let diag = discover_skills_diagnostic_with_home(dir.path(), None, Some(home.path())).await;

        assert_eq!(names(&plain), names(&diag.loaded));
        assert!(skip_codes(&diag).contains(&"no_frontmatter"));
        // Every scanned root is reported, present or not — 4 personal roots
        // (project/.kervan, project/.agents, ~/.kervan, ~/.agents).
        assert_eq!(diag.roots.len(), 4, "roots: {:?}", diag.roots);
        assert!(diag.roots.iter().any(|r| r.origin == ORIGIN_AGENTS));
    }

    #[tokio::test]
    async fn resolve_skill_with_home_distinguishes_active_and_blocked() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();

        // Project skill
        write_project_skill(dir.path(), "proj-resolve").await;
        // User skill
        write_user_skill(home.path(), false, "user-resolve").await;

        let enabled_gate = TrustGateConfig {
            enabled: true,
            allow_skill_scripts: false,
            trusted_workspaces: vec![],
        };

        // 1. Untrusted project skill with enabled gate resolves to BlockedByTrustGate (#351)
        let res_blocked = resolve_skill_with_home(
            dir.path(),
            Some(home.path()),
            Some(&enabled_gate),
            "proj-resolve",
        )
        .await
        .expect("must resolve");
        match res_blocked {
            SkillResolution::BlockedByTrustGate {
                skill,
                canonical_workspace,
                workspace_sha,
            } => {
                assert_eq!(skill.name, "proj-resolve");
                assert!(!canonical_workspace.is_empty());
                assert_eq!(workspace_sha.len(), 64);
            }
            SkillResolution::Active(_) => panic!("untrusted project skill must be blocked"),
        }

        // 2. User skill with enabled gate resolves to Active
        let res_user = resolve_skill_with_home(
            dir.path(),
            Some(home.path()),
            Some(&enabled_gate),
            "user-resolve",
        )
        .await
        .expect("must resolve");
        match res_user {
            SkillResolution::Active(skill) => assert_eq!(skill.name, "user-resolve"),
            SkillResolution::BlockedByTrustGate { .. } => panic!("user skill must not be blocked"),
        }

        // 3. Trusted project skill resolves to Active
        let trusted_gate = TrustGateConfig {
            enabled: true,
            allow_skill_scripts: false,
            trusted_workspaces: vec![build_entry(
                dir.path(),
                TrustScope::ReadOnly,
                TrustGrantVia::Cli,
            )],
        };
        let res_trusted = resolve_skill_with_home(
            dir.path(),
            Some(home.path()),
            Some(&trusted_gate),
            "proj-resolve",
        )
        .await
        .expect("must resolve");
        assert!(matches!(res_trusted, SkillResolution::Active(_)));

        // 4. Nonexistent skill resolves to None
        assert!(resolve_skill_with_home(
            dir.path(),
            Some(home.path()),
            Some(&enabled_gate),
            "ghost",
        )
        .await
        .is_none());
    }

    #[tokio::test]
    async fn load_skills_for_prompt_lean_gated_with_home_hermetic_seam() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();

        write_user_skill(home.path(), false, "hermetic-user-prompt").await;
        write_project_skill(dir.path(), "hermetic-proj-prompt").await;

        let enabled_gate = TrustGateConfig {
            enabled: true,
            allow_skill_scripts: false,
            trusted_workspaces: vec![],
        };

        let rendered = load_skills_for_prompt_lean_gated_with_home(
            dir.path(),
            Some(home.path()),
            Some(&enabled_gate),
        )
        .await
        .expect("skills found");

        assert!(rendered.contains("hermetic-user-prompt"));
        assert!(
            !rendered.contains("hermetic-proj-prompt"),
            "untrusted project skill must be omitted"
        );
    }
    // ---- #371: user-scope roots honour the brand home (KERVAN_HOME) ------

    /// Write a user-scope skill under an explicit brand-home root
    /// (`<root>/skills/<name>/SKILL.md`) — #371.
    async fn write_brand_skill(root: &std::path::Path, name: &str) {
        let skill_dir = root.join("skills").join(name);
        fs::create_dir_all(&skill_dir).await.unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Test skill {name}\n---\n\n# {name}\n"),
        )
        .await
        .unwrap();
    }

    /// User-scope client-native (`…/skills`) roots recorded in the snapshot,
    /// in scan order — the precedence chain the operator sees.
    fn user_native_roots(diag: &SkillDiagnostics) -> Vec<std::path::PathBuf> {
        diag.roots
            .iter()
            .filter(|r| {
                r.scope == "user" && r.origin == ORIGIN_KERVAN && r.path.ends_with("skills")
            })
            .map(|r| r.path.clone())
            .collect()
    }

    /// #371 acceptance: a skill installed under `KERVAN_HOME/skills` loads even
    /// when the legacy `$HOME/.kervan/skills` root does not exist at all.
    #[tokio::test]
    async fn brand_home_only_skill_loads_without_legacy_root() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_brand_skill(brand.path(), "brand-only-skill").await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(names(&diag.loaded), vec!["brand-only-skill"]);
        let loaded = &diag.loaded[0];
        assert_eq!(loaded.source, "user");
        assert!(
            loaded
                .path
                .starts_with(brand.path().to_string_lossy().as_ref()),
            "skill must come from the brand home: {}",
            loaded.path
        );

        // Brand root scanned first; the absent legacy root is still recorded
        // so the operator sees the whole chain.
        let roots = user_native_roots(&diag);
        assert_eq!(roots.len(), 2, "roots: {roots:?}");
        assert_eq!(roots[0], brand.path().join("skills"));
        assert_eq!(roots[1], legacy.path().join(".kervan").join("skills"));
        assert_eq!(diag.count("shadowed_by_precedence"), 0);
    }

    /// #371 compat: a skill that only exists under the legacy `$HOME/.kervan`
    /// root still loads, ONE advisory names that root and where to move it,
    /// and the legacy root is recorded in the precedence chain.
    #[tokio::test]
    async fn legacy_home_skill_still_loads_and_advisory_names_the_root() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        let legacy_root = legacy.path().join(".kervan");
        write_brand_skill(&legacy_root, "legacy-only-skill").await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(names(&diag.loaded), vec!["legacy-only-skill"]);
        assert_eq!(diag.loaded[0].source, "user");
        assert_eq!(diag.count("shadowed_by_precedence"), 0);

        // ONE single line, naming the legacy root and the brand-home target.
        let advisory = legacy_root_advisory(&legacy_root, brand.path());
        assert!(!advisory.contains('\n'), "advisory must be one line");
        assert!(
            advisory.contains(&legacy_root.to_string_lossy().to_string()),
            "advisory must name the legacy root: {advisory}"
        );
        assert!(
            advisory.contains(&brand.path().join("skills").to_string_lossy().to_string()),
            "advisory must name the brand-home target: {advisory}"
        );
        assert!(
            advisory.contains("KERVAN_HOME"),
            "advisory must name the override: {advisory}"
        );

        // The legacy root itself is a recorded scan root (what
        // `kervan skills status` shows), brand root first.
        let roots = user_native_roots(&diag);
        assert_eq!(
            roots,
            vec![brand.path().join("skills"), legacy_root.join("skills")]
        );
    }

    /// #371 no-regression: with `KERVAN_HOME` unset (`from_legacy_home` is
    /// exactly that shape) the brand root IS the legacy root — scanned once,
    /// so there is no duplicate entry and no bogus shadow diagnostic.
    #[tokio::test]
    async fn unset_kervan_home_scans_one_user_root() {
        let cwd = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_brand_skill(&home.path().join(".kervan"), "single-root-skill").await;

        let diag = discover_skills_diagnostic_with_home(cwd.path(), None, Some(home.path())).await;

        assert_eq!(names(&diag.loaded), vec!["single-root-skill"]);
        assert_eq!(
            user_native_roots(&diag),
            vec![home.path().join(".kervan").join("skills")],
            "the brand and legacy roots collapse into one"
        );
        assert_eq!(diag.count("shadowed_by_precedence"), 0);
    }

    /// #371 dedupe is canonical, not byte-wise: a legacy `$HOME/.kervan`
    /// symlinked to the brand home is scanned once.
    #[cfg(unix)]
    #[test]
    fn symlinked_legacy_root_is_deduped_canonically() {
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        std::os::unix::fs::symlink(brand.path(), legacy.path().join(".kervan")).unwrap();

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let roots = homes.kervan_roots();

        assert_eq!(roots.len(), 1, "one physical root: {roots:?}");
        assert!(!roots[0].legacy, "the brand root is the surviving one");
    }

    /// #371 precedence: brand home beats the legacy root for a same-name
    /// skill, with exactly ONE shadow diagnostic on the losing copy.
    #[tokio::test]
    async fn brand_home_wins_same_name_skill_with_one_shadow() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_brand_skill(brand.path(), "duel-skill").await;
        write_brand_skill(&legacy.path().join(".kervan"), "duel-skill").await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(diag.loaded.len(), 1, "one winner: {:?}", diag.loaded);
        assert!(
            diag.loaded[0]
                .path
                .starts_with(brand.path().to_string_lossy().as_ref()),
            "brand home wins: {}",
            diag.loaded[0].path
        );
        assert_eq!(diag.count("shadowed_by_precedence"), 1);
        let shadowed = diag
            .skipped
            .iter()
            .find(|s| s.reason.code() == "shadowed_by_precedence")
            .expect("shadowed legacy copy recorded");
        assert!(shadowed.path.starts_with(legacy.path()));

        let roots = user_native_roots(&diag);
        assert_eq!(roots.len(), 2);
        assert!(
            roots[0].starts_with(brand.path()),
            "brand root first: {roots:?}"
        );
        assert!(
            roots[1].starts_with(legacy.path()),
            "legacy root second: {roots:?}"
        );
    }

    /// #371: user-scope PLUGIN skill roots follow the same rule — brand home
    /// first, legacy `$HOME/.kervan/plugins` still honoured.
    #[tokio::test]
    async fn brand_home_plugin_skills_are_discovered() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        let plugin_skill = brand
            .path()
            .join("plugins")
            .join("brand-plugin")
            .join("skills")
            .join("brand-plugin-skill");
        fs::create_dir_all(&plugin_skill).await.unwrap();
        fs::write(
            plugin_skill.join("SKILL.md"),
            "---\nname: brand-plugin-skill\ndescription: from the brand home plugin\n---\n",
        )
        .await
        .unwrap();
        // Legacy user plugin, still discovered for compatibility.
        let legacy_skill = legacy
            .path()
            .join(".kervan")
            .join("plugins")
            .join("legacy-plugin")
            .join("skills")
            .join("legacy-plugin-skill");
        fs::create_dir_all(&legacy_skill).await.unwrap();
        fs::write(
            legacy_skill.join("SKILL.md"),
            "---\nname: legacy-plugin-skill\ndescription: from the legacy plugin\n---\n",
        )
        .await
        .unwrap();

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let scoped = discover_skills_scoped_with_homes(cwd.path(), &homes).await;

        assert_eq!(
            tuple_names(&scoped),
            vec!["brand-plugin-skill", "legacy-plugin-skill"]
        );
        assert!(scoped
            .iter()
            .all(|(s, scope)| s.source.starts_with("plugin:") && *scope == Scope::User));
    }

    // ══════════════════════════════════════════════════════════════════
    // #372 — bundled-skill provenance (`source: builtin`)
    // ══════════════════════════════════════════════════════════════════

    /// Write `<skills root>/.kervan-bundled.json` claiming the given names.
    async fn write_bundled_marker(brand_home: &std::path::Path, names: &[&str]) {
        let entries: Vec<String> = names
            .iter()
            .map(|name| format!("    \"{name}\": {{ \"kind\": \"dir\", \"sha256\": \"00\" }}"))
            .collect();
        let marker = format!(
            "{{\n  \"version\": \"2026.11.3\",\n  \"skills\": {{\n{}\n  }}\n}}\n",
            entries.join(",\n")
        );
        fs::write(
            brand_home
                .join("skills")
                .join(crate::skills_install::MARKER_FILE_NAME),
            marker,
        )
        .await
        .unwrap();
    }

    /// `(name, source)` pairs from a scan, sorted by name.
    fn sources(skills: &[SkillInfo]) -> Vec<(String, String)> {
        let mut pairs: Vec<(String, String)> = skills
            .iter()
            .map(|skill| (skill.name.clone(), skill.source.clone()))
            .collect();
        pairs.sort();
        pairs
    }

    /// #372 acceptance: entries the installer owns report `builtin`, entries
    /// the operator authored in the SAME root still report `user`.
    #[tokio::test]
    async fn marker_listed_brand_skills_report_builtin_others_stay_user() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_brand_skill(brand.path(), "bundled-one").await;
        write_brand_skill(brand.path(), "bundled-two").await;
        write_brand_skill(brand.path(), "my-own-skill").await;
        write_bundled_marker(brand.path(), &["bundled-one", "bundled-two"]).await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(
            sources(&diag.loaded),
            vec![
                ("bundled-one".to_string(), "builtin".to_string()),
                ("bundled-two".to_string(), "builtin".to_string()),
                ("my-own-skill".to_string(), "user".to_string()),
            ]
        );
        // Trust scope is untouched: bundled skills are still user scope.
        let scoped = discover_skills_scoped_with_homes(cwd.path(), &homes).await;
        assert!(
            scoped.iter().all(|(_, scope)| *scope == Scope::User),
            "provenance must not change the trust scope"
        );
    }

    /// The marker file and the installer's backup tree are never skills.
    #[tokio::test]
    async fn marker_and_backup_tree_are_never_scanned_as_skills() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_brand_skill(brand.path(), "bundled-one").await;
        write_bundled_marker(brand.path(), &["bundled-one"]).await;
        // A backup from a previous install, complete with a SKILL.md.
        let backup = brand
            .path()
            .join("skills")
            .join(crate::skills_install::BACKUP_DIR_NAME)
            .join("20260115T101500Z")
            .join("bundled-one");
        fs::create_dir_all(&backup).await.unwrap();
        fs::write(
            backup.join("SKILL.md"),
            "---\nname: bundled-one\ndescription: backed up copy\n---\n",
        )
        .await
        .unwrap();
        // A dot-prefixed flat stray is not a skill either.
        fs::write(
            brand.path().join("skills").join(".stray.md"),
            "---\ndescription: stray\n---\n",
        )
        .await
        .unwrap();

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(
            names(&diag.loaded),
            vec!["bundled-one"],
            "only the real skill loads: {:?}",
            diag.loaded
        );
        assert_eq!(diag.loaded[0].source, "builtin");
        assert_eq!(diag.skipped.len(), 0, "skipped: {:?}", diag.skipped);
    }

    /// Fail-soft: no marker → everything is `user` (pre-#372 behavior).
    #[tokio::test]
    async fn absent_marker_reports_every_entry_as_user() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_brand_skill(brand.path(), "bundled-one").await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(
            sources(&diag.loaded),
            vec![("bundled-one".to_string(), "user".to_string())]
        );
    }

    /// Fail-soft: a corrupt marker must not fabricate `builtin` claims.
    #[tokio::test]
    async fn corrupt_marker_falls_back_to_user_provenance() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        write_brand_skill(brand.path(), "bundled-one").await;
        fs::write(
            brand
                .path()
                .join("skills")
                .join(crate::skills_install::MARKER_FILE_NAME),
            b"{ this is not json",
        )
        .await
        .unwrap();

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(
            sources(&diag.loaded),
            vec![("bundled-one".to_string(), "user".to_string())],
            "a damaged marker degrades provenance, never invents it"
        );
    }

    /// Provenance matches the marker key even when the skill's frontmatter
    /// name differs from its directory name (the on-disk fallback).
    #[tokio::test]
    async fn frontmatter_name_differing_from_dir_name_still_reports_builtin() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        let skill_dir = brand.path().join("skills").join("dir-name");
        fs::create_dir_all(&skill_dir).await.unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: frontmatter-name\ndescription: renamed skill\n---\n",
        )
        .await
        .unwrap();
        write_bundled_marker(brand.path(), &["dir-name"]).await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(
            sources(&diag.loaded),
            vec![("frontmatter-name".to_string(), "builtin".to_string())],
            "the marker keys on the on-disk entry name"
        );
    }

    /// The legacy pre-#371 root has no marker wiring: its entries stay `user`
    /// even if a marker happens to exist there.
    #[tokio::test]
    async fn legacy_root_entries_are_never_tagged_builtin() {
        let cwd = tempdir().unwrap();
        let brand = tempdir().unwrap();
        let legacy = tempdir().unwrap();
        let legacy_root = legacy.path().join(".kervan");
        write_brand_skill(&legacy_root, "legacy-skill").await;
        write_bundled_marker(&legacy_root, &["legacy-skill"]).await;

        let homes = UserHomes::new(Some(brand.path()), Some(legacy.path()));
        let diag = discover_skills_diagnostic_with_homes(cwd.path(), None, &homes).await;

        assert_eq!(
            sources(&diag.loaded),
            vec![("legacy-skill".to_string(), "user".to_string())]
        );
    }

    /// `on_disk_entry_name` — the mapping the provenance fallback relies on.
    #[test]
    fn on_disk_entry_name_matches_installer_marker_keys() {
        assert_eq!(
            on_disk_entry_name(std::path::Path::new(
                "/home/u/.kervan/skills/alpha/SKILL.md"
            )),
            Some("alpha".to_string())
        );
        assert_eq!(
            on_disk_entry_name(std::path::Path::new(
                "/home/u/.kervan/skills/image-generation.md"
            )),
            Some("image-generation".to_string())
        );
    }
    /// #386 — a namespaced skill name in the directory its plugin created is
    /// SILENT: `stitch::extract-design-md` normalises to
    /// `stitch-extract-design-md`, so no spec and no mismatch warning.
    #[test]
    fn namespaced_skill_in_matching_directory_is_silent() {
        assert_eq!(
            dir_skill_name_diagnostic(
                "stitch::extract-design-md",
                "stitch-extract-design-md",
                "/home/u/.kervan/skills/stitch-extract-design-md/SKILL.md",
            ),
            None,
            "a namespaced name matching its directory must not warn"
        );
    }

    /// #386 — a genuine dirname mismatch still warns, and says both names.
    #[test]
    fn genuine_directory_mismatch_still_warns() {
        let warning = dir_skill_name_diagnostic("fm-name", "dir-name", "/p/SKILL.md")
            .expect("mismatch must warn");
        assert!(
            warning.contains("does not match directory name"),
            "{warning}"
        );
        assert!(warning.contains("fm-name"), "{warning}");
        assert!(warning.contains("dir-name"), "{warning}");
    }

    /// #386 — a namespaced name that does NOT match its directory still warns.
    #[test]
    fn namespaced_name_with_wrong_directory_still_warns() {
        let warning =
            dir_skill_name_diagnostic("stitch::extract-design-md", "other-dir", "/p/SKILL.md")
                .expect("a namespaced name in the wrong directory must warn");
        assert!(
            warning.contains("does not match directory name"),
            "{warning}"
        );
    }

    /// #386 — an invalid namespaced form still hits the spec warning, not the
    /// mismatch one (the branches stay distinct).
    #[test]
    fn invalid_namespaced_name_still_hits_the_spec_warning() {
        for bad in ["a::b::c", "::b", "a::", "NS::name", "ns::Name"] {
            let warning = dir_skill_name_diagnostic(bad, "anything", "/p/SKILL.md")
                .unwrap_or_else(|| panic!("{bad:?} must warn"));
            assert!(
                warning.contains("violates the name spec"),
                "{bad:?}: {warning}"
            );
        }
    }

    /// #386 — end to end through the scanner: the namespaced name is what the
    /// catalog exposes, and it comes from the frontmatter, not the directory.
    #[tokio::test]
    async fn namespaced_skill_loads_under_its_namespaced_name() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        write_dir_skill_raw(
            dir.path(),
            "stitch-extract-design-md",
            "---\nname: stitch::extract-design-md\ndescription: namespaced skill\n---\nbody\n",
        )
        .await;
        let names = project_skill_names(dir.path(), home.path()).await;
        assert!(
            names.contains(&"stitch::extract-design-md".to_string()),
            "namespaced name must be the catalog name: {names:?}"
        );
        assert!(!names.contains(&"stitch-extract-design-md".to_string()));
    }
    #[tokio::test]
    async fn shadow_mode_user_scope_wins_name_collisions() {
        let dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        // Project skill: would win the historical project-first dedupe.
        write_dir_skill_raw(
            dir.path(),
            "shadow-duel",
            "---\nname: shadow-duel\ndescription: untrusted project copy\n---\n# body\n",
        )
        .await;
        // Same-named user skill: the operator's trusted copy.
        let user_root = home
            .path()
            .join(".kervan")
            .join("skills")
            .join("shadow-duel");
        fs::create_dir_all(&user_root).await.unwrap();
        fs::write(
            user_root.join("SKILL.md"),
            "---\nname: shadow-duel\ndescription: user copy\n---\n# body\n",
        )
        .await
        .unwrap();

        // Gate OFF (shadow), registry empty => workspace untrusted.
        let gate = TrustGateConfig::default();
        let diag =
            discover_skills_diagnostic_with_home(dir.path(), Some(&gate), Some(home.path())).await;

        let winners: Vec<_> = diag
            .loaded
            .iter()
            .filter(|s| s.name == "shadow-duel")
            .collect();
        assert_eq!(winners.len(), 1, "exactly one copy loads");
        assert!(
            winners[0]
                .path
                .contains(&home.path().join(".kervan").to_string_lossy().to_string()),
            "the USER copy must win in shadow mode: {}",
            winners[0].path
        );

        let dropped = diag
            .skipped
            .iter()
            .find(|s| s.name_hint.as_deref() == Some("shadow-duel"))
            .expect("dropped project copy recorded");
        match &dropped.reason {
            SkipReason::ShadowedByPrecedence { by } => {
                assert!(
                    by.starts_with(home.path().join(".kervan")),
                    "the diagnostic names the user entry that kept the slot: {by:?}"
                );
            }
            other => panic!("expected ShadowedByPrecedence, got {other:?}"),
        }
    }
}

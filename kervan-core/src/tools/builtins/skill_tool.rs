use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tokio::fs;

use crate::discovery::skills::{discover_skills_gated, discover_skills_scoped, Scope, SkillInfo};
use crate::engine::trust::{self, TrustDecision, TrustGateConfig};
use crate::tools::trait_def::*;

const MAX_SKILL_BYTES: u64 = 256 * 1024;

/// SkillTool — load skill content on demand at runtime.
///
/// Mirrors Claude Code's Skill tool: the agent invokes it with a skill name,
/// and the tool returns the full SKILL.md content so the agent can follow it.
/// This avoids pre-loading all skills into the system prompt (which wastes
/// context window), instead loading only what's needed when it's needed.
pub struct SkillTool {
    cwd: PathBuf,
    /// Start-time snapshot of the workspace trust gate (#321). `None` = no
    /// gate snapshot (legacy callers, tests): discovery and activation
    /// behave exactly as before. Project-scope skills are gated on the
    /// workspace trust registry; user-scope skills are never gated.
    /// Accepted limitation: the snapshot is taken at construction, so a
    /// mid-session `trust add` unblocks sessions immediately but skill
    /// visibility only updates on restart / config reload (follow-up:
    /// re-seed the snapshot on the reload path).
    trust: Option<TrustGateConfig>,
}

impl SkillTool {
    pub fn new(cwd: PathBuf) -> Self {
        Self { cwd, trust: None }
    }

    /// Attach the workspace trust gate snapshot (#321). Project-scope
    /// skills are then hidden from `__list__` and refused on activation
    /// when the gate is enabled and the workspace has no trust entry.
    pub fn with_trust_gate(mut self, gate: TrustGateConfig) -> Self {
        self.trust = Some(gate);
        self
    }

    /// Whether `root` is a PROJECT-scope scan root (#321/#322): either of
    /// the two personal project skill roots (`.kervan` and `.agents`) or
    /// any project plugin skills directory. Everything under
    /// `<cwd>/.kervan/...` — including plugins — is Project scope per the
    /// #321 semantics.
    fn is_project_scan_root(&self, root: &Path) -> bool {
        root == self.cwd.join(".kervan").join("skills")
            || root == self.cwd.join(".agents").join("skills")
            || root.starts_with(self.cwd.join(".kervan").join("plugins"))
    }

    /// Whether `root` is the project scan root AND the trust gate is
    /// enabled with no trust entry for this workspace (#321). Loading a
    /// skill is a read, so any trusted scope suffices. User-scope roots
    /// are never gated, and the registry lookup runs only when a
    /// project-scope skill actually resolved.
    fn project_skill_blocked(&self, root: &Path) -> bool {
        let Some(gate) = self.trust.as_ref() else {
            return false;
        };
        if !gate.enabled {
            return false;
        }
        if !self.is_project_scan_root(root) {
            return false;
        }
        matches!(
            trust::lookup(&gate.trusted_workspaces, &self.cwd),
            TrustDecision::Untrusted { .. }
        )
    }

    /// Whether the trust gate is enabled AND this workspace is untrusted —
    /// i.e. gated discovery hides every Project-scope skill (both personal
    /// roots and project plugins). Cheap pre-filter before the raw-scan
    /// fallback in [`Self::find_skill_rooted`].
    fn project_scope_blocked(&self) -> bool {
        let Some(gate) = self.trust.as_ref() else {
            return false;
        };
        gate.enabled
            && matches!(
                trust::lookup(&gate.trusted_workspaces, &self.cwd),
                TrustDecision::Untrusted { .. }
            )
    }

    /// Canonical workspace + registry key for the audit records.
    fn canonical_workspace(&self) -> (String, String) {
        let canonical = trust::canonicalize(&self.cwd);
        let sha = trust::path_sha256(&canonical);
        (trust::sanitize_display(&canonical.to_string_lossy()), sha)
    }

    /// Find and read a specific skill by name (#322).
    ///
    /// Resolution is discovery-driven: the same scan roots, precedence
    /// order (project/.kervan > project/.agents > ~/.kervan > ~/.agents >
    /// plugins), first-wins dedupe, and trust filtering as the `__list__`
    /// catalog — so what the catalog advertises is exactly what activation
    /// resolves. This also fixes the historical asymmetry where plugin
    /// skills were listed but not loadable. Name normalization is
    /// unchanged. Returns the raw content (incl. frontmatter), the source
    /// label, and the matched scan ROOT so the caller can gate by
    /// scan-root scope rather than string matching.
    async fn find_skill_rooted(&self, name: &str) -> Option<(String, String, PathBuf)> {
        // Normalize: strip leading slash
        let name = name.trim_start_matches('/');
        if name.is_empty() || name.contains("..") || name.contains('/') || name.contains('\\') {
            return None;
        }

        // Gated discovery: precedence-correct winner; the trust gate has
        // already hidden blocked Project-scope skills here.
        let skills = discover_skills_gated(&self.cwd, self.trust.as_ref()).await;
        if let Some(skill) = skills.iter().find(|s| s.name == name) {
            return self.read_skill_entry(skill).await;
        }

        // Not visible. With the gate enabled and this workspace untrusted,
        // that may be a Project-scope skill the gate dropped: resolve from
        // the raw scan (which keeps Project roots first) and return it so
        // the caller emits the #321 remediation message + audit record
        // instead of a plain miss. Only Project-scope entries are surfaced
        // through this path — User-scope skills always appear in the gated
        // list above, and a genuine miss finds nothing here either.
        if self.project_scope_blocked() {
            let scoped = discover_skills_scoped(&self.cwd).await;
            if let Some((skill, scope)) = scoped.iter().find(|(s, _)| s.name == name) {
                if *scope == Scope::Project {
                    return self.read_skill_entry(skill).await;
                }
            }
        }

        None
    }

    /// Read + re-validate a discovered entry: symlink-safe path rooted in
    /// its scan root and size-capped. Returns `(content, source, scan
    /// root)` — the same tuple shape the pre-#322 hand-rolled search
    /// returned. The directory-format flag is derived from the path
    /// (discovery appends `SKILL.md` for directory-format entries).
    async fn read_skill_entry(&self, skill: &SkillInfo) -> Option<(String, String, PathBuf)> {
        let path = PathBuf::from(&skill.path);
        let directory_format = path.ends_with("SKILL.md");
        let root = scan_root_of(&path)?;
        if !is_safe_skill_path(&path, &root, directory_format) {
            return None;
        }
        let content = fs::read_to_string(&path).await.ok()?;
        if content.len() as u64 > MAX_SKILL_BYTES {
            return None;
        }
        Some((content, skill.source.clone(), root))
    }
}

/// Scan ROOT of a discovered skill path (#322): directory-format entries
/// end in `SKILL.md` (root = the skill dir's parent), flat entries live
/// directly in the root. Returns `None` only for malformed discovery
/// paths (no parent component).
fn scan_root_of(skill_path: &Path) -> Option<PathBuf> {
    let parent = skill_path.parent()?;
    if skill_path.ends_with("SKILL.md") {
        parent.parent().map(|p| p.to_path_buf())
    } else {
        Some(parent.to_path_buf())
    }
}

fn is_safe_skill_path(
    path: &std::path::Path,
    root: &std::path::Path,
    directory_format: bool,
) -> bool {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.file_type().is_file() => {}
        _ => return false,
    }
    let target = match path.canonicalize() {
        Ok(target) => target,
        Err(_) => return false,
    };
    let root = match root.canonicalize() {
        Ok(root) => root,
        Err(_) => return false,
    };
    // Compare fully canonical components: `path` may contain symlinked
    // ancestors (macOS /var -> private/var) that would never prefix-match the
    // canonicalized `root`.
    target.starts_with(&root)
        && (!directory_format
            || target
                .parent()
                .is_some_and(|parent| parent.starts_with(&root)))
}

#[async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        "Skill"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["skill", "LoadSkill"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "skill": {
                    "type": "string",
                    "description": "The skill name to load. E.g., \"test-driven-development\", \"using-superpowers\", \"brainstorming\". Use \"__list__\" to see all available skills."
                }
            })),
            required: Some(vec!["skill".to_string()]),
            description: Some("Load a skill's full instructions by name. Use this BEFORE starting any task — if a skill might apply, check it first. Skills give you detailed workflows for specific task types.".to_string()),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn prompt(&self) -> String {
        "Load a skill's full instructions. Use whenever a skill might apply to your task — check for matching skills before starting work. Built-in domain skills include team-orchestration (multi-agent DAGs), team-worktrees (git worktree isolation), catalog-lineage (deliverable freshness & W3C PROV), fleet-mesh (distributed fleet operations), fable5-buff (deep reasoning), and image-generation. Use '__list__' to see all available skills.".to_string()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        match input.get("skill").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => ValidationResult::Ok,
            _ => ValidationResult::Invalid {
                message: "Missing or empty 'skill' field".to_string(),
                code: None,
            },
        }
    }

    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        // Skill tool is always safe — it only reads files
        ToolPermissionCheckResult::Allow {
            updated_input: _input.clone(),
        }
    }

    async fn call(
        &self,
        input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let skill_name = input.get("skill").and_then(|v| v.as_str()).unwrap_or("");

        // Special: list all available skills
        if skill_name == "__list__" {
            // #321: the catalog respects the workspace trust gate —
            // untrusted project-scope skills are hidden (fail-closed) or
            // listed with a shadow audit record.
            let skills = discover_skills_gated(&self.cwd, self.trust.as_ref()).await;
            let mut lines = Vec::new();
            lines.push(format!("# Available Skills ({})\n", skills.len()));
            for s in &skills {
                let desc = s.description.as_deref().unwrap_or("(no description)");
                lines.push(format!("- **{}** [{}]: {}", s.name, s.source, desc));
            }
            let text = lines.join("\n");
            return Ok(ToolResult {
                data: json!({
                    "success": true,
                    "skill_name": "__list__",
                    "content": text,
                    "count": skills.len(),
                }),
                is_error: false,
            });
        }

        // Load specific skill
        match self.find_skill_rooted(skill_name).await {
            Some((content, source, root)) => {
                // #321: activating a project-scope skill from an untrusted
                // workspace is refused when the gate is enabled. The
                // envelope is the standard not-found shape (hide, don't
                // leak), but the message names the remediation command.
                if self.project_skill_blocked(&root) {
                    let (canonical_str, sha) = self.canonical_workspace();
                    trust::emit_to(
                        None,
                        trust::skill_blocked_event(&canonical_str, &sha, skill_name),
                    );
                    return Ok(ToolResult {
                        data: json!({
                            "success": false,
                            "skill_name": skill_name,
                            "error": format!(
                                "Skill '{}' is blocked by the workspace trust gate (untrusted workspace). Ask the operator: kervan trust add '{}'",
                                skill_name, canonical_str
                            ),
                        }),
                        is_error: true,
                    });
                }
                Ok(ToolResult {
                    data: json!({
                        "success": true,
                        "skill_name": skill_name,
                        "source": source,
                        "content": content,
                    }),
                    is_error: false,
                })
            }
            None => Ok(ToolResult {
                data: json!({
                    "success": false,
                    "skill_name": skill_name,
                    "error": format!("Skill '{}' not found. Use Skill(skill: \"__list__\") to see available skills.", skill_name),
                }),
                is_error: true,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::query_engine::NoopProgressSender;
    use std::io::Write;

    async fn write_project_skill(dir: &Path, name: &str, description: &str) {
        let skill_dir = dir.join(".kervan").join("skills").join(name);
        tokio::fs::create_dir_all(&skill_dir).await.unwrap();
        let md = format!(
            "---\nname: {}\ndescription: {}\n---\n\n# {}\n\nBody.\n",
            name, description, name
        );
        tokio::fs::write(skill_dir.join("SKILL.md"), md)
            .await
            .unwrap();
    }

    async fn call_skill(tool: &SkillTool, skill: &str) -> ToolResult {
        tool.call(
            json!({ "skill": skill }),
            &ToolContext::default(),
            &NoopProgressSender,
        )
        .await
        .expect("call succeeds")
    }

    #[tokio::test]
    async fn test_skill_list() {
        let tmp = tempfile::tempdir().unwrap();
        let skills_dir = tmp.path().join(".kervan").join("skills").join("test-skill");
        std::fs::create_dir_all(&skills_dir).unwrap();
        let mut f = std::fs::File::create(skills_dir.join("SKILL.md")).unwrap();
        writeln!(
            f,
            "---\ndescription: Test skill for unit tests\n---\n\n# Test Skill\n\nDo the thing."
        )
        .unwrap();

        // Use the tmp dir as cwd to test project-level skill discovery
        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = tool.find_skill_rooted("test-skill").await;
        assert!(result.is_some());
        let (content, _, root) = result.unwrap();
        assert!(content.contains("Test Skill"));
        assert!(content.contains("Do the thing"));
        assert_eq!(root, tmp.path().join(".kervan").join("skills"));
    }

    #[tokio::test]
    async fn test_skill_not_found() {
        let tool = SkillTool::new(PathBuf::from("/tmp"));
        // Search for a skill name that is extremely unlikely to exist
        let result = tool.find_skill_rooted("zzz-nonexistent-skill-12345").await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_team_orchestration_skill_discovery_and_loading() {
        // Compile-time assertion that SKILL.md exists and is valid UTF-8:
        let skill_raw = include_str!("../../../../.kervan/skills/team-orchestration/SKILL.md");
        assert!(skill_raw.contains("name: team-orchestration"));
        assert!(skill_raw.contains("Multi-Agent Team Orchestration"));

        // Hermetic tempdir test seam:
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = tmp
            .path()
            .join(".kervan")
            .join("skills")
            .join("team-orchestration");
        tokio::fs::create_dir_all(&skill_dir).await.unwrap();
        tokio::fs::write(skill_dir.join("SKILL.md"), skill_raw)
            .await
            .unwrap();

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = tool.find_skill_rooted("team-orchestration").await;
        assert!(
            result.is_some(),
            "team-orchestration skill should be found in hermetic tempdir"
        );
        let (content, source, root) = result.unwrap();
        assert_eq!(source, "project");
        assert_eq!(root, tmp.path().join(".kervan").join("skills"));
        assert!(content.contains("name: team-orchestration"));
        assert!(content.contains("Multi-Agent Team Orchestration"));
        assert!(content.contains("software_audit"));
        assert!(content.contains("refactor_analysis"));

        // Also verify discovery::skills discovers it in tempdir
        let discovered = crate::discovery::skills::discover_skills(tmp.path()).await;
        let skill_info = discovered
            .iter()
            .find(|s| s.name == "team-orchestration")
            .expect("team-orchestration should be discovered");
        assert_eq!(skill_info.source, "project");
        assert!(skill_info
            .description
            .as_ref()
            .map(|d| d.contains("DAG teams"))
            .unwrap_or(false));
    }

    #[tokio::test]
    async fn test_modular_domain_skills_compile_and_load() {
        // Compile-time checks for modular split skills
        let worktrees_raw = include_str!("../../../../.kervan/skills/team-worktrees/SKILL.md");
        assert!(worktrees_raw.contains("name: team-worktrees"));
        assert!(worktrees_raw.contains("Ephemeral Git Worktree Isolation"));

        let catalog_raw = include_str!("../../../../.kervan/skills/catalog-lineage/SKILL.md");
        assert!(catalog_raw.contains("name: catalog-lineage"));
        assert!(catalog_raw.contains("Asset Catalog & Lineage Tracking"));

        let fleet_mesh_raw = include_str!("../../../../.kervan/skills/fleet-mesh/SKILL.md");
        assert!(fleet_mesh_raw.contains("name: fleet-mesh"));

        // Hermetic tempdir verification
        let tmp = tempfile::tempdir().unwrap();
        let skills_root = tmp.path().join(".kervan").join("skills");

        let wt_dir = skills_root.join("team-worktrees");
        tokio::fs::create_dir_all(&wt_dir).await.unwrap();
        tokio::fs::write(wt_dir.join("SKILL.md"), worktrees_raw)
            .await
            .unwrap();

        let cat_dir = skills_root.join("catalog-lineage");
        tokio::fs::create_dir_all(&cat_dir).await.unwrap();
        tokio::fs::write(cat_dir.join("SKILL.md"), catalog_raw)
            .await
            .unwrap();

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let wt_res = tool.find_skill_rooted("team-worktrees").await;
        assert!(wt_res.is_some());
        assert!(wt_res.unwrap().0.contains("isolate_worktrees"));

        let cat_res = tool.find_skill_rooted("catalog-lineage").await;
        assert!(cat_res.is_some());
        assert!(cat_res.unwrap().0.contains("CatalogTool"));

        let discovered = crate::discovery::skills::discover_skills(tmp.path()).await;
        assert!(discovered.iter().any(|s| s.name == "team-worktrees"));
        assert!(discovered.iter().any(|s| s.name == "catalog-lineage"));
    }

    /// #321: fail-closed gate refuses an explicit activation of a blocked
    /// project-scope skill with the remediation text naming the trust
    /// command and the canonical workspace — and never leaks content.
    #[tokio::test]
    async fn blocked_activation_refuses_with_remediation() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "proj-blocked", "A blocked project skill.").await;

        let gate = TrustGateConfig {
            enabled: true,
            trusted_workspaces: vec![],
        };
        let tool = SkillTool::new(tmp.path().to_path_buf()).with_trust_gate(gate);

        let result = call_skill(&tool, "proj-blocked").await;
        assert!(result.is_error, "blocked activation must be an error");
        assert_eq!(result.data["success"], false);
        let err = result.data["error"].as_str().unwrap();
        assert!(
            err.contains("blocked by the workspace trust gate"),
            "message must name the gate: {err}"
        );
        assert!(
            err.contains("kervan trust add"),
            "remediation must name the trust command: {err}"
        );
        let canonical = trust::canonicalize(tmp.path());
        assert!(
            err.contains(canonical.to_string_lossy().as_ref()),
            "remediation must name the canonical workspace: {err}"
        );
        assert!(result.data.get("content").is_none(), "no content may leak");
    }

    /// #321: fail-closed gate hides project skills from `__list__`.
    #[tokio::test]
    async fn gated_list_hides_untrusted_project_skills() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "proj-hidden", "Hidden from the catalog.").await;

        let gate = TrustGateConfig {
            enabled: true,
            trusted_workspaces: vec![],
        };
        let tool = SkillTool::new(tmp.path().to_path_buf()).with_trust_gate(gate);
        let result = call_skill(&tool, "__list__").await;
        assert!(!result.is_error);
        let content = result.data["content"].as_str().unwrap();
        assert!(
            !content.contains("proj-hidden"),
            "untrusted project skill must not be listed: {content}"
        );
    }

    /// #321: shadow mode keeps the skill visible in `__list__` and the
    /// legacy (no gate) behavior is identical.
    #[tokio::test]
    async fn shadow_list_keeps_project_skills_visible() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "proj-shadow", "Visible in shadow mode.").await;

        let shadow =
            SkillTool::new(tmp.path().to_path_buf()).with_trust_gate(TrustGateConfig::default());
        let result = call_skill(&shadow, "__list__").await;
        assert!(result.data["content"]
            .as_str()
            .unwrap()
            .contains("proj-shadow"));

        // Legacy construction (no gate snapshot) behaves identically.
        let legacy = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&legacy, "__list__").await;
        assert!(result.data["content"]
            .as_str()
            .unwrap()
            .contains("proj-shadow"));
    }

    /// #321: `read-only` trust is sufficient — loading a skill is a read.
    #[tokio::test]
    async fn trusted_workspace_activates_project_skill() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "proj-trusted", "A trusted project skill.").await;

        for scope in [trust::TrustScope::ReadOnly, trust::TrustScope::Full] {
            let entry = trust::build_entry(tmp.path(), scope, trust::TrustGrantVia::Cli);
            let gate = TrustGateConfig {
                enabled: true,
                trusted_workspaces: vec![entry],
            };
            let tool = SkillTool::new(tmp.path().to_path_buf()).with_trust_gate(gate);
            let result = call_skill(&tool, "proj-trusted").await;
            assert!(
                !result.is_error,
                "scope {scope:?} must be enough to activate"
            );
            assert_eq!(result.data["source"], "project");
            assert!(result.data["content"]
                .as_str()
                .unwrap()
                .contains("A trusted project skill."));
        }
    }

    // ---- #322: discovery-driven resolution + .agents/skills/ roots ----

    /// #322: find resolves the precedence winner — the project-native copy
    /// beats the project cross-client copy; after the native copy is
    /// removed, the `.agents` copy resolves with the right root.
    #[tokio::test]
    async fn find_skill_returns_precedence_winner() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "duelist", "Native duelist").await;
        let agents_dir = tmp.path().join(".agents").join("skills").join("duelist");
        tokio::fs::create_dir_all(&agents_dir).await.unwrap();
        tokio::fs::write(
            agents_dir.join("SKILL.md"),
            "---\ndescription: Cross-client duelist\n---\n\nAGENTS BODY MARKER\n",
        )
        .await
        .unwrap();

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let (content, source, root) = tool
            .find_skill_rooted("duelist")
            .await
            .expect("skill must resolve");
        assert_eq!(source, "project");
        assert_eq!(root, tmp.path().join(".kervan").join("skills"));
        assert!(
            content.contains("Native duelist"),
            "winner must be the native copy: {content}"
        );

        // Remove the native copy: the cross-client copy becomes the winner.
        tokio::fs::remove_dir_all(tmp.path().join(".kervan").join("skills").join("duelist"))
            .await
            .unwrap();
        let (content, source, root) = tool
            .find_skill_rooted("duelist")
            .await
            .expect("cross-client copy must resolve after native removal");
        assert_eq!(source, "project");
        assert_eq!(root, tmp.path().join(".agents").join("skills"));
        assert!(content.contains("AGENTS BODY MARKER"));
    }

    /// #322: plugin skills were listed but NOT loadable before (the old
    /// search loop only looked at the two personal roots). Discovery-driven
    /// resolution fixes the asymmetry.
    #[tokio::test]
    async fn plugin_skill_resolvable_through_find() {
        let tmp = tempfile::tempdir().unwrap();
        let plug_dir = tmp
            .path()
            .join(".kervan")
            .join("plugins")
            .join("my-plugin")
            .join("skills")
            .join("plug-skill");
        tokio::fs::create_dir_all(&plug_dir).await.unwrap();
        tokio::fs::write(
            plug_dir.join("SKILL.md"),
            "---\ndescription: Plugin skill\n---\n\nPLUGIN BODY\n",
        )
        .await
        .unwrap();

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let (content, source, root) = tool
            .find_skill_rooted("plug-skill")
            .await
            .expect("plugin skill must resolve");
        assert_eq!(source, "plugin:my-plugin");
        assert_eq!(root, plug_dir.parent().unwrap());
        assert!(content.contains("PLUGIN BODY"));
    }

    /// #322 keeps #321 intact: a Project-scope skill in the cross-client
    /// `.agents` root is refused with the remediation message when the
    /// gate is enabled and the workspace is untrusted — no content leak.
    #[tokio::test]
    async fn agents_project_skill_blocked_by_trust_gate() {
        let tmp = tempfile::tempdir().unwrap();
        let agents_dir = tmp
            .path()
            .join(".agents")
            .join("skills")
            .join("blocked-agents");
        tokio::fs::create_dir_all(&agents_dir).await.unwrap();
        tokio::fs::write(
            agents_dir.join("SKILL.md"),
            "---\ndescription: Gated cross-client skill\n---\n\nSECRET BODY\n",
        )
        .await
        .unwrap();

        let gate = TrustGateConfig {
            enabled: true,
            trusted_workspaces: vec![],
        };
        let tool = SkillTool::new(tmp.path().to_path_buf()).with_trust_gate(gate);
        let result = call_skill(&tool, "blocked-agents").await;
        assert!(result.is_error);
        let err = result.data["error"].as_str().unwrap();
        assert!(err.contains("blocked by the workspace trust gate"), "{err}");
        assert!(err.contains("kervan trust add"), "{err}");
        assert!(result.data.get("content").is_none(), "no content may leak");
    }

    /// #322 keeps #321 intact: project PLUGIN skills are Project scope too
    /// (discovery gates them, so activation refuses with remediation).
    #[tokio::test]
    async fn plugin_project_skill_blocked_by_trust_gate() {
        let tmp = tempfile::tempdir().unwrap();
        let plug_dir = tmp
            .path()
            .join(".kervan")
            .join("plugins")
            .join("p")
            .join("skills")
            .join("gated-plug");
        tokio::fs::create_dir_all(&plug_dir).await.unwrap();
        tokio::fs::write(
            plug_dir.join("SKILL.md"),
            "---\ndescription: P\n---\n\nBODY\n",
        )
        .await
        .unwrap();

        let gate = TrustGateConfig {
            enabled: true,
            trusted_workspaces: vec![],
        };
        let tool = SkillTool::new(tmp.path().to_path_buf()).with_trust_gate(gate);
        let result = call_skill(&tool, "gated-plug").await;
        assert!(result.is_error);
        assert!(result.data["error"]
            .as_str()
            .unwrap()
            .contains("kervan trust add"));
        assert!(result.data.get("content").is_none());
    }

    /// #322: shadow mode (default gate) and the legacy no-gate constructor
    /// both keep cross-client project skills usable.
    #[tokio::test]
    async fn agents_project_skill_visible_in_shadow_and_legacy() {
        let tmp = tempfile::tempdir().unwrap();
        let agents_dir = tmp
            .path()
            .join(".agents")
            .join("skills")
            .join("shadow-agents");
        tokio::fs::create_dir_all(&agents_dir).await.unwrap();
        tokio::fs::write(
            agents_dir.join("SKILL.md"),
            "---\ndescription: Shadow cross-client skill\n---\n\nVISIBLE\n",
        )
        .await
        .unwrap();

        let shadow =
            SkillTool::new(tmp.path().to_path_buf()).with_trust_gate(TrustGateConfig::default());
        let result = call_skill(&shadow, "shadow-agents").await;
        assert!(!result.is_error);
        assert_eq!(result.data["source"], "project");
        assert!(result.data["content"].as_str().unwrap().contains("VISIBLE"));

        let legacy = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&legacy, "shadow-agents").await;
        assert!(
            !result.is_error,
            "legacy (no gate) must resolve cross-client skills"
        );
    }
}

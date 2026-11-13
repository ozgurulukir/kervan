use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tokio::fs;

use crate::discovery::skills::discover_skills_gated;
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
        if root != self.cwd.join(".kervan").join("skills") {
            return false;
        }
        matches!(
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

    /// Find and read a specific skill by name.
    /// Searches project (<cwd>/.kervan/skills/, takes precedence) then
    /// user (~/.kervan/skills/). Returns the raw content (incl.
    /// frontmatter), the source label, and the matched search ROOT so the
    /// caller can gate by scan-root scope rather than string matching.
    async fn find_skill_rooted(&self, name: &str) -> Option<(String, String, PathBuf)> {
        // Normalize: strip leading slash
        let name = name.trim_start_matches('/');
        if name.is_empty() || name.contains("..") || name.contains('/') || name.contains('\\') {
            return None;
        }

        let project_dir = self.cwd.join(".kervan").join("skills");
        let mut search_dirs: Vec<(PathBuf, &str)> = vec![(project_dir.clone(), "project")];
        // User-level skills
        if let Ok(home) = std::env::var("HOME") {
            search_dirs.push((PathBuf::from(&home).join(".kervan").join("skills"), "user"));
        }

        for (dir, source) in &search_dirs {
            // Try directory format: <name>/SKILL.md
            let skill_file = dir.join(name).join("SKILL.md");
            if is_safe_skill_path(&skill_file, dir, true) {
                if let Ok(content) = fs::read_to_string(&skill_file).await {
                    if content.len() as u64 > MAX_SKILL_BYTES {
                        return None;
                    }
                    return Some((content, source.to_string(), dir.clone()));
                }
            }
            // Try flat file format: <name>.md
            let flat_file = dir.join(format!("{}.md", name));
            if is_safe_skill_path(&flat_file, dir, false) {
                if let Ok(content) = fs::read_to_string(&flat_file).await {
                    if content.len() as u64 > MAX_SKILL_BYTES {
                        return None;
                    }
                    return Some((content, source.to_string(), dir.clone()));
                }
            }
        }

        None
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
}

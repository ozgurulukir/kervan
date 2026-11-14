use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::fs;

use crate::discovery::skills::{discover_skills_gated, discover_skills_scoped, Scope, SkillInfo};
use crate::engine::trust::{self, TrustDecision, TrustGateConfig};
use crate::tools::trait_def::*;

const MAX_SKILL_BYTES: u64 = 256 * 1024;

/// #332: the catalog meta-command accepted by the `skill` parameter. It is
/// NOT a skill name, so it rides along as one extra member of the schema
/// `enum` rather than as a second parameter (a dedicated boolean/`all`
/// parameter would let the model ask for an empty listing *or* a skill at
/// once, which is not the semantics of the tool).
const LIST_SKILLS_COMMAND: &str = "__list__";

/// #329: the shared, swappable workspace trust-gate snapshot. One cell is
/// owned by the daemon (retained on its `SharedState`) and handed to the
/// `SkillTool` at registry-build time, so a `config reload` or a live
/// `trust add`/`revoke` can re-seed skill visibility WITHOUT a restart:
/// the reload/trust handlers write the cell and the very next `__list__` /
/// activation sees the fresh gate.
pub type SkillTrustCell = Arc<RwLock<Option<TrustGateConfig>>>;

/// Allocate a fresh cell seeded with `gate` (`None` = no gate snapshot).
pub fn trust_cell(gate: Option<TrustGateConfig>) -> SkillTrustCell {
    Arc::new(RwLock::new(gate))
}

/// #334 (policy B): the live set of directories belonging to skills that
/// were ACTIVATED on this session. Mirrors the #329 trust-cell pattern —
/// one cell is created at daemon startup, cloned into the `SkillTool`
/// (which inserts on activation) and into every `PermissionBridge` (which
/// reads it from the executor's read-only gate) — so no restart is needed
/// and both halves always observe the same set.
///
/// Only DIRECTORY-FORMAT skills (`<dir>/SKILL.md`) contribute their own
/// directory. Flat legacy files (`<scan-root>/<name>.md`) contribute
/// NOTHING: their "directory" is the shared scan root, which would grant
/// execution over every sibling skill.
pub type SkillScriptDirs = Arc<RwLock<HashSet<PathBuf>>>;

/// Allocate a fresh, empty activated-skill directory cell.
pub fn script_dirs_cell() -> SkillScriptDirs {
    Arc::new(RwLock::new(HashSet::new()))
}

/// SkillTool — load skill content on demand at runtime.
///
/// Mirrors Claude Code's Skill tool: the agent invokes it with a skill name,
/// and the tool returns the full SKILL.md content so the agent can follow it.
/// This avoids pre-loading all skills into the system prompt (which wastes
/// context window), instead loading only what's needed when it's needed.
pub struct SkillTool {
    cwd: PathBuf,
    /// Live workspace trust-gate snapshot (#321, #329). `None` = no gate
    /// snapshot (legacy callers, tests): discovery and activation behave
    /// exactly as before. Project-scope skills are gated on the workspace
    /// trust registry; user-scope skills are never gated. Behind a shared
    /// cell, NOT a plain field: the daemon retains a clone of the same cell
    /// and re-seeds it on `config reload` / `trust add` / `trust revoke`, so
    /// skill visibility tracks trust changes without a restart.
    trust: SkillTrustCell,
    /// #324: skill names activated on this instance. Advisory only — it
    /// drives the "already activated earlier" note on repeat activation.
    /// Content is ALWAYS re-sent in full: API-level compaction may have
    /// dropped the earlier copy, so dedupe must never withhold it.
    activated: Mutex<HashSet<String>>,
    /// #332: names that GATED discovery returned at registry-build time —
    /// exactly the entries the `__list__` catalog would show, i.e. the
    /// activatable set for this workspace under the current trust
    /// snapshot. Used only to constrain the `skill` parameter as a JSON
    /// Schema `enum`; resolution still re-runs discovery, so a stale
    /// snapshot can never widen what is loadable. Empty = no enum
    /// (free-text fallback for library/test callers that never ran
    /// discovery).
    known_names: Vec<String>,
    /// #334: directories of the directory-format skills activated through
    /// this tool, shared with the daemon's permission bridges so the
    /// executor can allow a bundled-script Bash call in a read-only scope.
    /// Insertion happens on SUCCESSFUL activation only.
    script_dirs: SkillScriptDirs,
}

impl SkillTool {
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            trust: trust_cell(None),
            activated: Mutex::new(HashSet::new()),
            known_names: Vec::new(),
            script_dirs: script_dirs_cell(),
        }
    }

    /// Share an externally owned activated-skill directory cell (#334) — the
    /// daemon's startup path passes the same cell it stamps onto the
    /// permission bridges, so an activation here is immediately visible to
    /// the executor's read-only gate.
    pub fn with_script_dirs_cell(mut self, cell: SkillScriptDirs) -> Self {
        self.script_dirs = cell;
        self
    }

    /// The live activated-skill directory cell (#334).
    pub fn script_dirs_cell(&self) -> SkillScriptDirs {
        Arc::clone(&self.script_dirs)
    }

    /// #334: record `dir` as an activated skill directory. Directory-format
    /// skills only (the caller checks); the path is canonicalized when
    /// possible so the executor's canonical prefix check compares like with
    /// like.
    fn record_script_dir(&self, dir: &Path) {
        let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        self.script_dirs
            .write()
            .expect("skill script dirs cell lock poisoned")
            .insert(canonical);
    }

    /// Attach the workspace trust gate snapshot (#321). Project-scope
    /// skills are then hidden from `__list__` and refused on activation
    /// when the gate is enabled and the workspace has no trust entry.
    pub fn with_trust_gate(self, gate: TrustGateConfig) -> Self {
        *self.trust.write().expect("skill trust cell lock poisoned") = Some(gate);
        self
    }

    /// Share an externally owned trust cell (#329) — the daemon's startup
    /// path passes the cell it retains on `SharedState`, so re-seeding the
    /// cell re-seeds this tool too.
    pub fn with_trust_gate_cell(mut self, cell: SkillTrustCell) -> Self {
        self.trust = cell;
        self
    }

    /// The live trust cell (#329): the daemon keeps this handle to re-seed
    /// the snapshot on config reload / trust mutations.
    pub fn trust_cell(&self) -> SkillTrustCell {
        Arc::clone(&self.trust)
    }

    /// Lock-read snapshot of the live gate. Cloned (the gate is small) so no
    /// lock guard is ever held across an `await` — the discovery calls below
    /// are async and their futures must stay `Send`.
    fn trust_snapshot(&self) -> Option<TrustGateConfig> {
        self.trust
            .read()
            .expect("skill trust cell lock poisoned")
            .clone()
    }

    /// Constrain the `skill` parameter to `names` (#332). Callers pass the
    /// output of the SAME gated discovery used for the catalog prompt, so
    /// the enum carries the final normalized names the catalog shows —
    /// never raw filenames, and never a skill the trust gate hides.
    /// Passing an empty list leaves the historical free-text schema in
    /// place (and the registry builder omits the tool entirely instead).
    pub fn with_known_names(mut self, names: Vec<String>) -> Self {
        self.known_names = names;
        self
    }

    /// #332: the values the `skill` parameter accepts at the schema level —
    /// the discovered skill names plus the [`LIST_SKILLS_COMMAND`] catalog
    /// meta-command. `None` when discovery was never supplied (empty
    /// `known_names`): the schema then stays free-text.
    fn schema_enum_values(&self) -> Option<Vec<String>> {
        if self.known_names.is_empty() {
            return None;
        }
        let mut values = self.known_names.clone();
        // Defensive: a skill literally named `__list__` cannot shadow the
        // meta-command, so never emit the value twice.
        if !values.iter().any(|n| n == LIST_SKILLS_COMMAND) {
            values.push(LIST_SKILLS_COMMAND.to_string());
        }
        Some(values)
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
        let Some(gate) = self.trust_snapshot() else {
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
        let Some(gate) = self.trust_snapshot() else {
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
    /// unchanged. Returns the resolved skill: raw content (incl.
    /// frontmatter — stripped at activation, #324), the source label, the
    /// matched scan ROOT for trust gating, and the resolved FILE path /
    /// skill directory that #324 uses to build the structured wrapper.
    async fn find_skill_rooted(&self, name: &str) -> Option<ResolvedSkill> {
        // Normalize: strip leading slash
        let name = name.trim_start_matches('/');
        if name.is_empty() || name.contains("..") || name.contains('/') || name.contains('\\') {
            return None;
        }

        // Gated discovery: precedence-correct winner; the trust gate has
        // already hidden blocked Project-scope skills here.
        let skills = discover_skills_gated(&self.cwd, self.trust_snapshot().as_ref()).await;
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
    /// its scan root and size-capped. Returns the resolved skill (#324):
    /// raw content (frontmatter stripped later, at activation), source
    /// label, matched scan root, skill directory, and the directory-format
    /// flag (discovery appends `SKILL.md` for directory-format entries).
    async fn read_skill_entry(&self, skill: &SkillInfo) -> Option<ResolvedSkill> {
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
        let skill_dir = path.parent()?.to_path_buf();
        Some(ResolvedSkill {
            content,
            source: skill.source.clone(),
            scan_root: root,
            skill_dir,
            directory_format,
        })
    }

    /// #324 activation dedupe: records `name` as activated and returns
    /// whether it had been activated before on this instance. Advisory —
    /// repeat activation still re-sends the FULL content (API-level
    /// compaction may have dropped the earlier copy); the caller only
    /// prefixes an HTML-comment note.
    fn notes_repeat_activation(&self, name: &str) -> bool {
        !self
            .activated
            .lock()
            .expect("skill activation set lock poisoned")
            .insert(name.to_string())
    }

    /// #324: build the structured activation wrapper around the raw skill
    /// content — frontmatter stripped via
    /// [`crate::discovery::frontmatter::split_frontmatter`], XML-tagged
    /// envelope with name+source attributes, a `Skill directory:` line,
    /// a one-line `>` description when the frontmatter had one, an
    /// optional `Compatibility:` line (#331), and a capped
    /// `<skill_resources>` listing for directory-format skills (listing
    /// only — file contents are never eagerly read).
    async fn build_wrapped_content(&self, name: &str, resolved: &ResolvedSkill) -> String {
        let (yaml, body) = crate::discovery::frontmatter::split_frontmatter(&resolved.content);
        // Parse the frontmatter once; the read-through accessor serves the
        // optional fields (#323 `raw_pairs`) — `description` and
        // `compatibility` are the only ones rendered in the wrapper.
        let frontmatter = yaml
            .as_deref()
            .map(crate::discovery::frontmatter::parse_lenient);
        let description = frontmatter
            .as_ref()
            .and_then(|fm| fm.description.clone())
            .filter(|d| !d.is_empty());
        // #331: the agentskills.io `compatibility` field names the client/
        // toolchain a skill was authored for, which is worth surfacing AT
        // activation time (a skill may load fine here yet target a
        // different toolchain). Absent or blank ⇒ no line at all, so the
        // wrapper stays byte-identical to the #324 shape.
        let compatibility = frontmatter
            .as_ref()
            .and_then(|fm| fm.optional_field("compatibility"))
            .and_then(render_compatibility);

        let mut parts: Vec<String> = Vec::new();
        parts.push(format!(
            "<skill_content name=\"{name}\" source=\"{}\">",
            resolved.source
        ));
        parts.push(format!(
            "Skill directory: {}",
            display_root(&resolved.skill_dir)
        ));
        if let Some(desc) = description {
            parts.push(format!("> {desc}"));
        }
        // #331 ordering: header block (tags, directory, description,
        // compatibility) then machine-readable `<skill_resources>`, then
        // the body — i.e. the line is emitted AFTER the `>` description
        // and BEFORE the resource listing.
        if let Some(compat) = compatibility {
            parts.push(format!("Compatibility: {compat}"));
        }
        if resolved.directory_format {
            let (entries, capped) = list_bundled_resources(&resolved.skill_dir).await;
            if !entries.is_empty() {
                parts.push("<skill_resources>".to_string());
                for entry in entries {
                    parts.push(format!("  <file>{entry}</file>"));
                }
                if capped {
                    parts.push("<!-- listing may be incomplete -->".to_string());
                }
                parts.push("</skill_resources>".to_string());
            }
        }
        parts.push(body.trim_start().to_string());
        parts.push("</skill_content>".to_string());
        parts.join("\n")
    }
}

/// A skill resolved for activation (#324): raw content, source label, the
/// matched scan root (trust gating), the skill directory (wrapper anchor
/// + resource listing root), and the directory-format flag — true for
///   `<dir>/SKILL.md` layout, false for flat `<scan-root>/<name>.md`.
struct ResolvedSkill {
    content: String,
    source: String,
    scan_root: PathBuf,
    skill_dir: PathBuf,
    directory_format: bool,
}

/// Bundled-resource subdirectories of a directory-format skill (#324).
const RESOURCE_SUBDIRS: [&str; 3] = ["scripts", "references", "assets"];

/// Maximum entries in the `<skill_resources>` listing (#324); beyond this
/// the listing truncates and the caller adds the incompleteness note.
const MAX_LISTED_ENTRIES: usize = 50;

/// Cap on the `Compatibility:` wrapper value (#331) — the agentskills.io
/// limit on the `compatibility` frontmatter field. Over-length values are
/// truncated with a trailing ellipsis, never skipped: an over-long
/// compatibility note must not cost the skill its activation (lenient rules).
const MAX_COMPATIBILITY_LEN: usize = 500;

/// #331: fold the optional `compatibility` frontmatter value into ONE
/// renderable wrapper line — whitespace runs (block-scalar newlines
/// included) collapse to single spaces — and cap it at
/// [`MAX_COMPATIBILITY_LEN`] CHARS (not bytes, so multi-byte values are
/// never split mid-codepoint), appending `…` when truncated. Returns `None`
/// for an absent/blank value so the caller emits no line at all.
fn render_compatibility(raw: &str) -> Option<String> {
    let folded = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if folded.is_empty() {
        return None;
    }
    if folded.chars().count() <= MAX_COMPATIBILITY_LEN {
        return Some(folded);
    }
    let mut truncated: String = folded.chars().take(MAX_COMPATIBILITY_LEN).collect();
    truncated.push('…');
    Some(truncated)
}

/// One-level-deep listing of a directory-format skill's bundled
/// resources (#324): `scripts/`, `references/`, `assets/`, sorted,
/// directory entries suffixed `/`. Returns the entries plus whether the
/// listing was capped. LISTING ONLY: file contents are never read here
/// (progressive disclosure — resources are read on demand via Read).
async fn list_bundled_resources(skill_dir: &Path) -> (Vec<String>, bool) {
    let mut entries = Vec::new();
    for sub in RESOURCE_SUBDIRS {
        let Ok(mut read_dir) = fs::read_dir(skill_dir.join(sub)).await else {
            continue;
        };
        while let Ok(Some(entry)) = read_dir.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            let suffix = match entry.file_type().await {
                Ok(t) if t.is_dir() => "/",
                _ => "",
            };
            entries.push(format!("{sub}/{name}{suffix}"));
        }
    }
    entries.sort();
    if entries.len() <= MAX_LISTED_ENTRIES {
        return (entries, false);
    }
    entries.truncate(MAX_LISTED_ENTRIES);
    (entries, true)
}

/// Best absolute display form of a path (#324 wrapper): canonicalized
/// when possible, raw otherwise (canonicalize fails for removed paths).
fn display_root(path: &Path) -> String {
    match path.canonicalize() {
        Ok(abs) => abs.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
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
        // #332: when discovery supplied the activatable names, the `skill`
        // parameter becomes a JSON Schema `enum` — a hallucinated skill
        // name is then unrepresentable in the tool call instead of costing
        // a round trip on the not-found envelope. `__list__` is one of the
        // allowed values (see LIST_SKILLS_COMMAND). Empty `known_names`
        // keeps the historical free-text description verbatim so library
        // and test callers are unaffected.
        let skill_property = match self.schema_enum_values() {
            Some(allowed) => json!({
                "type": "string",
                "enum": allowed,
                "description": format!(
                    "The skill to load — one of the {} skills discoverable in this workspace. Use \"{}\" to print the catalog.",
                    self.known_names.len(),
                    LIST_SKILLS_COMMAND
                )
            }),
            None => json!({
                "type": "string",
                "description": "The skill name to load. E.g., \"test-driven-development\", \"using-superpowers\", \"brainstorming\". Use \"__list__\" to see all available skills."
            }),
        };
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({ "skill": skill_property })),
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
        if skill_name == LIST_SKILLS_COMMAND {
            // #321: the catalog respects the workspace trust gate —
            // untrusted project-scope skills are hidden (fail-closed) or
            // listed with a shadow audit record.
            let skills = discover_skills_gated(&self.cwd, self.trust_snapshot().as_ref()).await;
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
            Some(resolved) => {
                // #321: activating a project-scope skill from an untrusted
                // workspace is refused when the gate is enabled. The
                // envelope is the standard not-found shape (hide, don't
                // leak), but the message names the remediation command.
                if self.project_skill_blocked(&resolved.scan_root) {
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
                // #334: a SUCCESSFUL activation of a directory-format skill
                // makes that skill's own directory eligible for the
                // read-only bundled-script allowance. Flat legacy files grant
                // nothing — their "directory" is the shared scan root.
                if resolved.directory_format {
                    self.record_script_dir(&resolved.skill_dir);
                }
                let mut content = self.build_wrapped_content(skill_name, &resolved).await;
                if self.notes_repeat_activation(skill_name) {
                    // #324 dedupe: same FULL content, advisory note only.
                    // Re-send-by-design — API-level compaction may have
                    // dropped the earlier copy, so pointer-only dedupe
                    // risks silent instruction loss.
                    content = format!(
                        "<!-- skill '{skill_name}' was already activated earlier; re-sent for reference -->\n{content}"
                    );
                }
                Ok(ToolResult {
                    data: json!({
                        "success": true,
                        "skill_name": skill_name,
                        "source": resolved.source,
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
        let resolved = result.unwrap();
        assert!(resolved.content.contains("Test Skill"));
        assert!(resolved.content.contains("Do the thing"));
        assert_eq!(
            resolved.scan_root,
            tmp.path().join(".kervan").join("skills")
        );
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
        let result = call_skill(&tool, "team-orchestration").await;
        assert!(
            !result.is_error,
            "team-orchestration skill should activate in hermetic tempdir"
        );
        assert_eq!(result.data["source"], "project");
        let content = result.data["content"].as_str().unwrap();
        // #324: the activation payload is the structured wrapper —
        // frontmatter stripped, XML envelope, Skill directory line,
        // one-line description, body intact, closing tag.
        assert!(
            content.starts_with("<skill_content name=\"team-orchestration\" source=\"project\">"),
            "wrapper opening tag: {content}"
        );
        let expected_dir = tmp
            .path()
            .join(".kervan")
            .join("skills")
            .join("team-orchestration");
        let expected_dir = expected_dir
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            content.contains(&format!("Skill directory: {expected_dir}")),
            "Skill directory line must name the skill dir: {content}"
        );
        assert!(
            !content.contains("name: team-orchestration"),
            "frontmatter yaml must be stripped from the wrapper: {content}"
        );
        assert!(
            content.contains("> Design, validate, and execute multi-agent DAG teams"),
            "one-line description from frontmatter: {content}"
        );
        assert!(content.contains("Multi-Agent Team Orchestration"));
        assert!(content.contains("software_audit"));
        assert!(content.contains("refactor_analysis"));
        assert!(
            content.trim_end().ends_with("</skill_content>"),
            "wrapper closing tag: {content}"
        );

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
        assert!(wt_res.unwrap().content.contains("isolate_worktrees"));

        let cat_res = tool.find_skill_rooted("catalog-lineage").await;
        assert!(cat_res.is_some());
        assert!(cat_res.unwrap().content.contains("CatalogTool"));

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
            allow_skill_scripts: false,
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
        assert!(
            !err.contains("<skill_content"),
            "#324: no wrapper fragment may leak through the error envelope"
        );
    }

    /// #321: fail-closed gate hides project skills from `__list__`.
    #[tokio::test]
    async fn gated_list_hides_untrusted_project_skills() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "proj-hidden", "Hidden from the catalog.").await;

        let gate = TrustGateConfig {
            allow_skill_scripts: false,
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
                allow_skill_scripts: false,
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
        let resolved = tool
            .find_skill_rooted("duelist")
            .await
            .expect("skill must resolve");
        assert_eq!(resolved.source, "project");
        assert_eq!(
            resolved.scan_root,
            tmp.path().join(".kervan").join("skills")
        );
        assert!(
            resolved.content.contains("Native duelist"),
            "winner must be the native copy: {}",
            resolved.content
        );

        // Remove the native copy: the cross-client copy becomes the winner.
        tokio::fs::remove_dir_all(tmp.path().join(".kervan").join("skills").join("duelist"))
            .await
            .unwrap();
        let resolved = tool
            .find_skill_rooted("duelist")
            .await
            .expect("cross-client copy must resolve after native removal");
        assert_eq!(resolved.source, "project");
        assert_eq!(
            resolved.scan_root,
            tmp.path().join(".agents").join("skills")
        );
        assert!(resolved.content.contains("AGENTS BODY MARKER"));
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
        let resolved = tool
            .find_skill_rooted("plug-skill")
            .await
            .expect("plugin skill must resolve");
        assert_eq!(resolved.source, "plugin:my-plugin");
        assert_eq!(resolved.scan_root, plug_dir.parent().unwrap());
        assert!(resolved.content.contains("PLUGIN BODY"));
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
            allow_skill_scripts: false,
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
            allow_skill_scripts: false,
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

    // ---- #324: structured activation wrapping + resources + dedupe ----

    /// #324: a directory-format skill activates as a structured wrapper —
    /// frontmatter stripped, Skill directory line, one-line description,
    /// and a sorted one-level `<skill_resources>` listing (dirs suffixed
    /// `/`; file contents never eagerly read).
    #[tokio::test]
    async fn activation_wraps_skill_with_resource_listing() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = tmp.path().join(".kervan").join("skills").join("res-skill");
        tokio::fs::create_dir_all(skill_dir.join("scripts").join("deep"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(skill_dir.join("references"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(skill_dir.join("assets"))
            .await
            .unwrap();
        tokio::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: res-skill\ndescription: Wraps resources for testing.\n---\n\n# Res Skill\n\nBODY MARKER\n",
        )
        .await
        .unwrap();
        tokio::fs::write(skill_dir.join("scripts").join("extract.py"), "print(1)\n")
            .await
            .unwrap();
        tokio::fs::write(
            skill_dir.join("scripts").join("deep").join("nested.txt"),
            "x\n",
        )
        .await
        .unwrap();
        tokio::fs::write(skill_dir.join("references").join("REFERENCE.md"), "# ref\n")
            .await
            .unwrap();
        tokio::fs::write(skill_dir.join("assets").join("logo.png"), "png\n")
            .await
            .unwrap();

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&tool, "res-skill").await;
        assert!(!result.is_error);
        let content = result.data["content"].as_str().unwrap();

        assert!(
            content.starts_with("<skill_content name=\"res-skill\" source=\"project\">"),
            "wrapper opening tag: {content}"
        );
        let expected_dir = skill_dir
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            content.contains(&format!("Skill directory: {expected_dir}")),
            "Skill directory line must name the skill dir: {content}"
        );
        assert!(
            content.contains("> Wraps resources for testing."),
            "one-line description: {content}"
        );
        assert!(
            !content.contains("name: res-skill"),
            "frontmatter yaml must be stripped: {content}"
        );
        assert!(
            content.contains("BODY MARKER"),
            "body must survive: {content}"
        );
        assert!(
            content.trim_end().ends_with("</skill_content>"),
            "closing tag: {content}"
        );

        // Resources: one level deep, sorted, directories suffixed `/`.
        let assets = content.find("<file>assets/").expect("assets listed");
        let references = content
            .find("<file>references/")
            .expect("references listed");
        let scripts = content.find("<file>scripts/").expect("scripts listed");
        assert!(
            assets < references && references < scripts,
            "entries must be sorted: {content}"
        );
        assert!(content.contains("<file>assets/logo.png</file>"));
        assert!(content.contains("<file>references/REFERENCE.md</file>"));
        assert!(content.contains("<file>scripts/extract.py</file>"));
        assert!(
            content.contains("<file>scripts/deep/</file>"),
            "one-level dirs suffixed `/`: {content}"
        );
        assert!(
            !content.contains("nested.txt"),
            "listing is one level deep only: {content}"
        );
        assert!(
            !content.contains("print(1)"),
            "listing only — file contents must never be eagerly read: {content}"
        );
    }

    /// #324: the resource listing caps at 50 entries and carries the
    /// incompleteness note when more exist.
    #[tokio::test]
    async fn resource_listing_caps_at_50_with_incomplete_note() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = tmp.path().join(".kervan").join("skills").join("cap-skill");
        tokio::fs::create_dir_all(skill_dir.join("scripts"))
            .await
            .unwrap();
        tokio::fs::write(
            skill_dir.join("SKILL.md"),
            "---\ndescription: Cap test.\n---\n\nBODY\n",
        )
        .await
        .unwrap();
        for i in 0..55 {
            tokio::fs::write(
                skill_dir.join("scripts").join(format!("s{i:03}.txt")),
                "x\n",
            )
            .await
            .unwrap();
        }

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&tool, "cap-skill").await;
        assert!(!result.is_error);
        let content = result.data["content"].as_str().unwrap();
        assert_eq!(
            content.matches("<file>").count(),
            50,
            "listing caps at 50 entries: {content}"
        );
        assert!(
            content.contains("<!-- listing may be incomplete -->"),
            "capped listing carries the note: {content}"
        );
        assert!(
            !content.contains("s054"),
            "entries past the cap are truncated: {content}"
        );
    }

    /// #324: flat-format skills wrap too, but omit the resources section.
    #[tokio::test]
    async fn flat_skill_wraps_without_resources_section() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".kervan").join("skills");
        tokio::fs::create_dir_all(&root).await.unwrap();
        tokio::fs::write(
            root.join("flat-skill.md"),
            "---\ndescription: A flat skill.\n---\n\nFLAT BODY MARKER\n",
        )
        .await
        .unwrap();

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&tool, "flat-skill").await;
        assert!(!result.is_error);
        let content = result.data["content"].as_str().unwrap();
        assert!(
            content.starts_with("<skill_content name=\"flat-skill\" source=\"project\">"),
            "flat skills still wrap: {content}"
        );
        assert!(content.contains("FLAT BODY MARKER"));
        assert!(
            !content.contains("<skill_resources>"),
            "flat format omits the resources section: {content}"
        );
    }

    /// #324: repeat activation re-sends the SAME full content prefixed
    /// with the advisory note — dedupe never withholds content because
    /// API-level compaction may have dropped the earlier copy.
    #[tokio::test]
    async fn repeat_activation_resends_full_content_with_note() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "dup-skill", "A dedupe test skill.").await;
        let tool = SkillTool::new(tmp.path().to_path_buf());

        let first = call_skill(&tool, "dup-skill").await;
        assert!(!first.is_error);
        let first_content = first.data["content"].as_str().unwrap();
        assert!(first_content.starts_with("<skill_content name=\"dup-skill\""));
        assert!(
            !first_content.contains("already activated"),
            "first activation carries no note: {first_content}"
        );

        let second = call_skill(&tool, "dup-skill").await;
        assert!(!second.is_error);
        let second_content = second.data["content"].as_str().unwrap();
        assert!(
            second_content.starts_with(
                "<!-- skill 'dup-skill' was already activated earlier; re-sent for reference -->\n"
            ),
            "second activation is prefixed with the note: {second_content}"
        );
        assert!(
            second_content.contains("<skill_content name=\"dup-skill\""),
            "full wrapper re-sent after the note: {second_content}"
        );
        assert!(
            second_content.contains("Body."),
            "full body re-sent (not pointer-only): {second_content}"
        );
    }
    // ---- #331: echo the optional `compatibility` field ----

    /// #331: write a directory-format skill whose frontmatter is supplied
    /// verbatim (so a test can attach optional fields such as
    /// `compatibility`) with a fixed `BODY MARKER` body. Returns the skill
    /// dir so callers can add bundled resources.
    async fn write_verbatim_frontmatter_skill(
        dir: &Path,
        name: &str,
        frontmatter: &str,
    ) -> PathBuf {
        let skill_dir = dir.join(".kervan").join("skills").join(name);
        tokio::fs::create_dir_all(&skill_dir).await.unwrap();
        let md = format!("---\n{frontmatter}\n---\n\n# {name}\n\nBODY MARKER\n");
        tokio::fs::write(skill_dir.join("SKILL.md"), md)
            .await
            .unwrap();
        skill_dir
    }

    /// #331: a non-empty `compatibility` value is echoed as ONE header line
    /// inside `<skill_content>`, AFTER the `>` description and BEFORE
    /// `<skill_resources>`; the JSON envelope keys are untouched.
    #[tokio::test]
    async fn compatibility_line_echoed_before_resources() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = write_verbatim_frontmatter_skill(
            tmp.path(),
            "compat-skill",
            "name: compat-skill\ndescription: Needs an external CLI.\ncompatibility: requires foo-cli >= 2.0",
        )
        .await;
        tokio::fs::create_dir_all(skill_dir.join("scripts"))
            .await
            .unwrap();
        tokio::fs::write(skill_dir.join("scripts").join("run.sh"), "echo hi\n")
            .await
            .unwrap();

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&tool, "compat-skill").await;
        assert!(
            !result.is_error,
            "compatibility must never block activation"
        );
        // JSON result keys unchanged by #331.
        assert_eq!(result.data["success"], true);
        assert_eq!(result.data["skill_name"], "compat-skill");
        assert_eq!(result.data["source"], "project");

        let content = result.data["content"].as_str().unwrap();
        let compat = content
            .find("Compatibility: requires foo-cli >= 2.0")
            .unwrap_or_else(|| panic!("compatibility line missing: {content}"));
        let description = content
            .find("> Needs an external CLI.")
            .unwrap_or_else(|| panic!("description line missing: {content}"));
        let resources = content
            .find("<skill_resources>")
            .unwrap_or_else(|| panic!("resource listing missing: {content}"));
        assert!(
            description < compat,
            "compatibility goes AFTER the description line: {content}"
        );
        assert!(
            compat < resources,
            "compatibility goes BEFORE <skill_resources>: {content}"
        );
        assert!(content.starts_with("<skill_content name=\"compat-skill\""));
        assert!(content.trim_end().ends_with("</skill_content>"));
        assert!(
            !content.contains("compatibility: requires"),
            "raw frontmatter yaml stays stripped: {content}"
        );
        assert_eq!(
            content.matches("Compatibility:").count(),
            1,
            "exactly one compatibility line: {content}"
        );
    }

    /// #331: absent `compatibility` ⇒ no line, and the wrapper is
    /// byte-identical to the #324 shape — for directory-format skills and
    /// for flat legacy `<root>/<name>.md` files alike.
    #[tokio::test]
    async fn absent_compatibility_leaves_wrapper_byte_identical() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = write_verbatim_frontmatter_skill(
            tmp.path(),
            "plain-skill",
            "name: plain-skill\ndescription: Plain skill without compatibility.",
        )
        .await;

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&tool, "plain-skill").await;
        assert!(!result.is_error);
        let content = result.data["content"].as_str().unwrap();
        assert!(
            !content.contains("Compatibility:"),
            "no compatibility line may appear: {content}"
        );
        let canonical_dir = skill_dir
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let expected = format!(
            "<skill_content name=\"plain-skill\" source=\"project\">\n\
             Skill directory: {canonical_dir}\n\
             > Plain skill without compatibility.\n\
             # plain-skill\n\
             \n\
             BODY MARKER\n\
             \n\
             </skill_content>"
        );
        assert_eq!(
            content, expected,
            "wrapper must stay byte-identical when compatibility is absent"
        );

        // Flat legacy `<root>/<name>.md`: same guarantee — no line at all.
        let skills_root = tmp.path().join(".kervan").join("skills");
        tokio::fs::write(
            skills_root.join("flat-legacy.md"),
            "---\nname: flat-legacy\ndescription: Flat legacy skill.\n---\n\nFLAT BODY\n",
        )
        .await
        .unwrap();
        let result = call_skill(&tool, "flat-legacy").await;
        assert!(!result.is_error, "flat legacy skill must still activate");
        let content = result.data["content"].as_str().unwrap();
        assert!(
            !content.contains("Compatibility:"),
            "flat legacy wrapper carries no compatibility line: {content}"
        );
        assert!(content.contains("FLAT BODY"), "body intact: {content}");
    }

    /// #331: an over-length `compatibility` value truncates at 500 CHARS
    /// (not bytes — the fixture is multi-byte) with a trailing ellipsis; it
    /// never panics and never skips the skill.
    #[tokio::test]
    async fn over_long_compatibility_truncates_with_ellipsis() {
        let tmp = tempfile::tempdir().unwrap();
        let long_value = "é".repeat(MAX_COMPATIBILITY_LEN + 100);
        write_verbatim_frontmatter_skill(
            tmp.path(),
            "long-compat",
            &format!(
                "name: long-compat\ndescription: Long compatibility value.\ncompatibility: {long_value}"
            ),
        )
        .await;

        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&tool, "long-compat").await;
        assert!(
            !result.is_error,
            "an over-length compatibility value must not skip the skill"
        );
        let content = result.data["content"].as_str().unwrap();
        let line = content
            .lines()
            .find(|line| line.starts_with("Compatibility: "))
            .unwrap_or_else(|| panic!("compatibility line missing: {content}"));
        let value = line.trim_start_matches("Compatibility: ");
        assert!(
            value.ends_with('…'),
            "truncated value carries the ellipsis: {line}"
        );
        assert_eq!(
            value.chars().count(),
            MAX_COMPATIBILITY_LEN + 1,
            "500 chars + ellipsis (chars, not bytes): {}",
            value.len()
        );
        assert_eq!(
            value.chars().filter(|c| *c == 'é').count(),
            MAX_COMPATIBILITY_LEN,
            "multi-byte value truncated by chars, never split mid-codepoint"
        );
        assert_eq!(content.matches("Compatibility:").count(), 1);
        assert!(content.contains("BODY MARKER"), "body survives: {content}");
    }

    /// #331: cross-client weirdness survives the lenient parser (#323
    /// rules) and lands verbatim on the single wrapper line — unquoted
    /// colons/quotes, and a `>` block scalar folded onto one line.
    #[tokio::test]
    async fn weird_compatibility_value_survives_lenient_parse() {
        let tmp = tempfile::tempdir().unwrap();
        write_verbatim_frontmatter_skill(
            tmp.path(),
            "weird-compat",
            "name: weird-compat\ndescription: Weird compatibility value.\n\
             compatibility: needs python >= 3.11 (set \"PYTHONPATH\", see https://example.test/a:b)",
        )
        .await;
        let tool = SkillTool::new(tmp.path().to_path_buf());
        let result = call_skill(&tool, "weird-compat").await;
        assert!(!result.is_error);
        let content = result.data["content"].as_str().unwrap();
        assert!(
            content.contains(
                "Compatibility: needs python >= 3.11 (set \"PYTHONPATH\", see https://example.test/a:b)"
            ),
            "inner colons/quotes stay verbatim: {content}"
        );

        // Block scalar: folds onto ONE line (no stray newline in the header).
        let tmp2 = tempfile::tempdir().unwrap();
        write_verbatim_frontmatter_skill(
            tmp2.path(),
            "block-compat",
            "name: block-compat\ndescription: Block scalar compatibility.\n\
             compatibility: >\n  requires docker\n  and jq >= 1.6",
        )
        .await;
        let tool2 = SkillTool::new(tmp2.path().to_path_buf());
        let result = call_skill(&tool2, "block-compat").await;
        assert!(!result.is_error);
        let content = result.data["content"].as_str().unwrap();
        assert!(
            content.contains("Compatibility: requires docker and jq >= 1.6"),
            "block scalar folds onto one line: {content}"
        );
        assert_eq!(content.matches("Compatibility:").count(), 1, "{content}");
    }

    // ---- #332: enum-constrained `skill` parameter -----------------------

    /// #332: names supplied by discovery ⇒ the `skill` property carries a
    /// JSON Schema `enum` with exactly those names plus the `__list__`
    /// meta-command (no more, no fewer).
    #[test]
    fn schema_enum_mirrors_discovered_names_plus_list_meta() {
        let tool = SkillTool::new(PathBuf::from("/tmp")).with_known_names(vec![
            "team-orchestration".to_string(),
            "catalog-lineage".to_string(),
            "fleet-mesh".to_string(),
        ]);
        let schema = tool.input_schema();
        let props = schema.properties.expect("properties present");
        let allowed: Vec<String> = props["skill"]["enum"]
            .as_array()
            .expect("enum array present")
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            allowed,
            vec![
                "team-orchestration".to_string(),
                "catalog-lineage".to_string(),
                "fleet-mesh".to_string(),
                "__list__".to_string(),
            ],
            "enum carries exactly the discovered names, then the meta-command"
        );
        // Still a required string property — the enum is an ADDITION.
        assert_eq!(props["skill"]["type"], "string");
        assert_eq!(schema.required, Some(vec!["skill".to_string()]));
    }

    /// #332: the meta-command is never duplicated, even if a discovered name
    /// collides with it (defensive: `__list__` is not a valid skill name).
    #[test]
    fn schema_enum_does_not_duplicate_list_meta() {
        let tool = SkillTool::new(PathBuf::from("/tmp"))
            .with_known_names(vec!["real-skill".to_string(), "__list__".to_string()]);
        let allowed = tool.schema_enum_values().expect("enum present");
        assert_eq!(
            allowed,
            vec!["real-skill".to_string(), "__list__".to_string()]
        );
        assert_eq!(allowed.iter().filter(|n| *n == "__list__").count(), 1);
    }

    /// #332 legacy/library behavior: with NO discovered names the schema is
    /// byte-identical to the pre-#332 free-text form (no `enum` key at all).
    #[test]
    fn schema_without_names_stays_free_text() {
        let tool = SkillTool::new(PathBuf::from("/tmp"));
        assert!(
            tool.schema_enum_values().is_none(),
            "no discovery ⇒ no enum values"
        );
        let schema = tool.input_schema();
        let props = schema.properties.expect("properties present");
        assert!(
            props["skill"].get("enum").is_none(),
            "free-text fallback must not emit an enum: {props}"
        );
        assert_eq!(props["skill"]["type"], "string");
        assert_eq!(
            props["skill"]["description"],
            "The skill name to load. E.g., \"test-driven-development\", \"using-superpowers\", \"brainstorming\". Use \"__list__\" to see all available skills."
        );
    }

    /// #332: `__list__` stays reachable through the very same parameter once
    /// the enum is in place — the catalog meta-command must keep working.
    #[tokio::test]
    async fn list_meta_command_still_works_with_enum_schema() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "enum-skill", "Enum test skill.").await;
        let tool = SkillTool::new(tmp.path().to_path_buf())
            .with_known_names(vec!["enum-skill".to_string()]);
        assert!(tool
            .schema_enum_values()
            .unwrap()
            .contains(&"__list__".to_string()));
        let result = call_skill(&tool, "__list__").await;
        assert!(!result.is_error);
        assert_eq!(result.data["skill_name"], "__list__");
        assert!(result.data["count"].as_u64().unwrap() >= 1);
    }

    /// #329: the trust snapshot is a LIVE cell, not a construction-time
    /// field — re-seeding it flips project-skill visibility in BOTH
    /// directions without rebuilding the tool (the daemon-reload path).
    /// Shadow → enabled (hide) and enabled+untrusted → trusted (show) are
    /// the two transitions issue #329 calls out.
    #[tokio::test]
    async fn test_trust_cell_reseed_flips_visibility_both_ways() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_skill(tmp.path(), "reseed-probe", "Re-seed probe skill.").await;
        let cwd = tmp.path().to_path_buf();

        // Startup seed: enabled gate, workspace NOT trusted ⇒ hidden.
        let cell = trust_cell(Some(TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![],
        }));
        let tool = SkillTool::new(cwd.clone()).with_trust_gate_cell(Arc::clone(&cell));
        let listed = call_skill(&tool, "__list__").await;
        let content = listed.data["content"].as_str().unwrap().to_string();
        assert!(
            !content.contains("reseed-probe"),
            "untrusted project skill must be hidden: {content}"
        );
        // Activation is refused with the remediation hint.
        let blocked = call_skill(&tool, "reseed-probe").await;
        assert!(blocked.is_error);
        assert!(blocked.data["error"]
            .as_str()
            .unwrap()
            .contains("kervan trust add"));

        // `kervan trust add` + reload: re-seed the SAME cell (what the reload
        // handler does with `shared.kervan_config.trust_gate`).
        *cell.write().unwrap() = Some(TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![trust::build_entry(
                &cwd,
                trust::TrustScope::ReadOnly,
                trust::TrustGrantVia::Cli,
            )],
        });
        let listed = call_skill(&tool, "__list__").await;
        let content = listed.data["content"].as_str().unwrap();
        assert!(
            content.contains("reseed-probe"),
            "trusted project skill must appear after re-seed: {content}"
        );
        let activated = call_skill(&tool, "reseed-probe").await;
        assert!(!activated.is_error, "activation must succeed after re-seed");

        // Inverse transition: fail-closed flip back to untrusted hides it
        // again on the very next call.
        *cell.write().unwrap() = Some(TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![],
        });
        let listed = call_skill(&tool, "__list__").await;
        let content = listed.data["content"].as_str().unwrap();
        assert!(
            !content.contains("reseed-probe"),
            "re-seeded untrusted gate must hide the skill again: {content}"
        );
    }

    /// #329: `with_trust_gate_cell` shares the daemon's cell — the tool's
    /// handle is the SAME `Arc` the reload path writes, so a seed applied to
    /// one side is visible to the other (no divergent copies).
    #[tokio::test]
    async fn test_trust_cell_handle_is_shared_with_seed_caller() {
        let tmp = tempfile::tempdir().unwrap();
        let cell = trust_cell(Some(TrustGateConfig::default()));
        let tool = SkillTool::new(tmp.path().to_path_buf()).with_trust_gate_cell(Arc::clone(&cell));
        let from_tool = tool.trust_cell();
        assert!(Arc::ptr_eq(&cell, &from_tool));
        *cell.write().unwrap() = None;
        assert!(tool.trust_snapshot().is_none());
        // `with_trust_gate` writes the cell in place (startup seed order
        // `new().with_trust_gate_cell(cell).with_known_names(..)` is safe).
        let tool = tool.with_trust_gate(TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![],
        });
        assert!(Arc::ptr_eq(&cell, &tool.trust_cell()));
        assert!(tool.trust_snapshot().map(|g| g.enabled).unwrap_or(false));
    }
}

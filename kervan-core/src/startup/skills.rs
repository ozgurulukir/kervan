// Skill-name / skill-tool registry helpers (split from startup.rs).
use super::*;

/// #332: the activatable skill names for this workspace under the CURRENT
/// trust snapshot — the single discovery pass the registry build is allowed
/// to make. Deliberately the same entry point (`discover_skills_gated`) the
/// `__list__` catalog, the Skill tool's resolution path and the prompt
/// builders use, so the schema `enum`, the catalog and activation can never
/// disagree about which names exist.
pub(crate) async fn skill_names_for_registry(
    cwd_str: &str,
    trust_gate: &engine::trust::TrustGateConfig,
) -> Vec<String> {
    kervan_core::discovery::skills::discover_skills_gated(
        std::path::Path::new(cwd_str),
        Some(trust_gate),
    )
    .await
    .into_iter()
    .map(|skill| skill.name)
    .collect()
}

/// #332 registration decision, kept as a pure helper so the zero-skills
/// omission is testable without standing up the whole registry: no
/// discoverable skills ⇒ `None` (the Skill tool is never registered — saves
/// its schema from every request and removes a dead tool from the model's
/// list); otherwise `Some(tool)` carrying the discovered names as the
/// schema `enum`, gated on the shared trust snapshot in `cell`.
///
/// #329: the gate arrives as the daemon's shared `cell` (already seeded with
/// the current `trust_gate`) rather than as a copied config value, so
/// `reseed_skill_catalog` reaches this tool without rebuilding the registry.
/// The cell is a required argument on purpose: a caller cannot silently
/// register an ungated Skill tool by forgetting to seed one.
///
/// #334: `script_dirs` is likewise the daemon's ONE activated-skill-directory
/// cell. The Skill tool inserts a directory on successful activation and the
/// permission bridges read the very same `Arc`, so a mid-session activation
/// makes that directory eligible for the read-only bundled-script allowance
/// without a restart. Required argument for the same reason as `cell`.
pub(crate) fn skill_tool_for_registry(
    cwd_str: &str,
    names: &[String],
    cell: &tools::builtins::SkillTrustCell,
    script_dirs: &tools::builtins::SkillScriptDirs,
) -> Option<tools::builtins::SkillTool> {
    if names.is_empty() {
        return None;
    }
    Some(
        tools::builtins::SkillTool::new(PathBuf::from(cwd_str))
            // #321: project-scope skill discovery + activation is gated on
            // the workspace trust registry (shadow = load + audit,
            // enabled = fail-closed).
            .with_trust_gate_cell(Arc::clone(cell))
            // #332: enum-constrain the `skill` parameter to exactly these.
            .with_known_names(names.to_vec())
            // #334: record activations into the daemon's shared dir cell.
            .with_script_dirs_cell(Arc::clone(script_dirs)),
    )
}

// Prompt and memory loading / catalog reseed (split from startup.rs).
use super::*;

/// Load the skill prompt; combine it into the append_system_prompt
/// fragment. Long-term memory is deliberately NOT part of this frozen
/// string — the engine rebuilds the memory fragment per query
/// (QueryEngineConfig.memory_store) so mid-session MemoryTool writes reach
/// the model without a restart. Returns (combined prompt, lean sub-agent
/// prompt, memory store).
pub(crate) async fn load_prompts_and_memory(
    cwd_str: &str,
    teams_enabled: bool,
    trust_gate: &engine::trust::TrustGateConfig,
) -> (
    Option<String>,
    Option<String>,
    Arc<engine::memory::MemoryStore>,
) {
    // Load long-term memory (injected live per query — see QueryEngineConfig)
    let memory_store = Arc::new(engine::memory::MemoryStore::load());

    // Skill + team guidance (memory rides in live per query). The
    // gate-dependent half lives in `build_skill_prompts` so the reload/trust
    // reseed path can recompute exactly the same fragments (#329).
    let (combined_append_prompt, lean_append_prompt) =
        build_skill_prompts(cwd_str, teams_enabled, trust_gate).await;

    (combined_append_prompt, lean_append_prompt, memory_store)
}

/// #329: the trust-gate-dependent half of the append system prompt, extracted
/// from [`load_prompts_and_memory`] so a `config reload` or a live
/// `trust add`/`revoke` can recompute the skill catalog WITHOUT rebuilding the
/// memory store.
///
/// Returns `(full append prompt, lean sub-agent prompt)`. The lean variant is
/// the names-only skill list for team sub-agents (#141): sub-agents
/// are leaf executors, so the team-orchestration guidance is dead weight for
/// them (executor.rs selects it via `kit.lean_subagent_context`).
pub(crate) async fn build_skill_prompts(
    cwd_str: &str,
    teams_enabled: bool,
    trust_gate: &engine::trust::TrustGateConfig,
) -> (Option<String>, Option<String>) {
    // #321: skill content is gated on the workspace trust snapshot —
    // untrusted project-scope skills are hidden in fail-closed mode, loaded
    // + audited (once, process-globally) in shadow mode.
    let skill_prompt = kervan_core::discovery::skills::load_skills_for_prompt_gated(
        std::path::Path::new(cwd_str),
        Some(trust_gate),
    )
    .await;
    if let Some(ref sp) = skill_prompt {
        kervan_core::log_lifecycle!(
            info,
            "Loaded skills into system prompt ({} chars)",
            sp.len()
        );
    }

    // Lean names-only variant for team sub-agents (#141).
    let lean_skill_prompt = kervan_core::discovery::skills::load_skills_for_prompt_lean_gated(
        std::path::Path::new(cwd_str),
        Some(trust_gate),
    )
    .await;

    // #372: the team rubric may only name companion skills that resolved for
    // THIS session. The names come from the same gated discovery the catalog
    // prompt is built from, so a trust-hidden or absent skill is never
    // advertised. Only the team fragment names skills, so when teams are
    // disabled the scan is skipped entirely.
    let resolved_skill_names: Vec<String> = if teams_enabled {
        kervan_core::discovery::skills::discover_skills_gated(
            std::path::Path::new(cwd_str),
            Some(trust_gate),
        )
        .await
        .into_iter()
        .map(|skill| skill.name)
        .collect()
    } else {
        Vec::new()
    };

    let lean_append_prompt = {
        let mut parts = Vec::new();
        if let Some(sp) = lean_skill_prompt {
            parts.push(sp);
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    };

    let combined_append_prompt = {
        let mut parts = Vec::new();
        if let Some(sp) = skill_prompt {
            parts.push(sp);
        }
        if teams_enabled {
            parts.push(build_team_guidance_prompt(&resolved_skill_names));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    };

    (combined_append_prompt, lean_append_prompt)
}

/// #329: re-seed the live skill trust snapshot + catalog prompt after a
/// `config reload` or a `trust add` / `trust revoke`.
///
/// Two things are re-seeded, and only these two:
///
/// 1. `shared.skill_trust_cell` — the shared cell the `SkillTool` (in the
///    live registry) reads on every `__list__` / activation call, so the
///    **very next** skill call sees the fresh gate. No restart, no registry
///    rebuild.
/// 2. `shared.skill_prompt` — the append-system-prompt catalog, recomputed
///    through the same gated loaders startup used, so the next engine built
///    from `SharedState` advertises exactly the skills the gate now allows
///    (and stops advertising the ones it now hides).
///
/// Deliberately NOT reset: the process-global audit-once sets in
/// `discovery::skills` (`SHADOW_AUDITED` / `BLOCKED_AUDITED`). Re-seeding is
/// an observation-path refresh, not a new trust decision, so re-emitting
/// `workspace.untrusted` / `trust.blocked` on every reload would be audit
/// spam on the fleet feed.
///
/// Known limitation (#332): the Skill tool's `skill`-parameter `enum` and the
/// sub-agent kit's append prompt are startup snapshots — they are baked into
/// the already-built registry / kit. Resolution re-runs gated discovery on
/// every call, so a stale enum can only be NARROWER than reality (never
/// wider): it can momentarily hide a newly trusted skill from the schema, but
/// it can never make a gate-hidden skill loadable.
pub(crate) async fn reseed_skill_catalog(
    shared: &SharedState,
    trust_gate: &engine::trust::TrustGateConfig,
) {
    // (1) Live gate snapshot for the already-registered SkillTool. Scope the
    // guard so no lock is held across the awaits below.
    {
        let mut guard = shared
            .skill_trust_cell
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(trust_gate.clone());
    }

    // (2) Catalog prompt. Read the inputs first, then await the loaders.
    let teams_enabled = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .teams
        .enabled;
    let (combined, _lean) =
        build_skill_prompts(&shared.workspace_cwd, teams_enabled, trust_gate).await;
    {
        let mut guard = shared
            .skill_prompt
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = combined;
    }
    kervan_core::log_lifecycle!(info,
        "[skills] re-seeded the trust-gate skill snapshot + catalog prompt for {} (gate enabled: {})",
        shared.workspace_cwd, trust_gate.enabled
    );
}

// Prompt bullet and team guidance builders (split from startup.rs).
use super::*;

/// The `Domain Skills & Modular Guidelines` bullet, restricted to the
/// companion skills that actually resolved for this session (#372).
///
/// `resolved_skills` are the session's discovered skill names — the very list
/// the `# Loaded Skills` catalog is built from (gated discovery, so a
/// trust-hidden project skill is excluded here too). An empty intersection
/// yields `None`: the rubric then emits NO bullet at all rather than dangling
/// `Skill(skill: "...")` references at skills the model cannot load (the
/// symptom this issue fixed for Windows installs that shipped no bundled
/// skills).
pub(crate) fn domain_skills_bullet(resolved_skills: &[String]) -> Option<String> {
    let hits: Vec<(&str, &str)> = DOMAIN_SKILL_HINTS
        .iter()
        .copied()
        .filter(|hint| {
            resolved_skills
                .iter()
                .any(|resolved| resolved.as_str() == hint.0)
        })
        .collect();
    let (last, rest) = hits.split_last()?;

    let mut bullet = String::from(
        "- **Domain Skills & Modular Guidelines:** For detailed execution workflows, load the focused companion ",
    );
    bullet.push_str(if hits.len() == 1 {
        "skill: "
    } else {
        "skills: "
    });
    for hint in rest {
        let (name, why) = *hint;
        bullet.push_str(&format!("`Skill(skill: \"{name}\")` {why}, "));
    }
    if !rest.is_empty() {
        bullet.push_str("or ");
    }
    bullet.push_str(&format!("`Skill(skill: \"{}\")` {}.", last.0, last.1));
    Some(bullet)
}

/// Team orchestration and sub-agent delegation decision rubric for the system prompt.
///
/// Remote-dispatch truth to keep this text pinned to: #77 landed the stream
/// 0x05 transport (production `MeshToolDispatcher` outbound, `MeshWorker`
/// sandbox inbound), so remote execution is live whenever the mesh is enabled;
/// affinity/capability misses fail loudly and `fallback_local: true` is the
/// only opt-in for local execution. See `engine/team/remote_dispatch.rs`.
///
/// `resolved_skills` is the session's resolved skill names (#372): the closing
/// domain-skills bullet is rendered from [`DOMAIN_SKILL_HINTS`] filtered by
/// that list, and omitted entirely when none of them resolved.
pub(crate) fn build_team_guidance_prompt(resolved_skills: &[String]) -> String {
    let mut prompt =
    "# Autonomous Teams & Sub-Agent Orchestration\n\n\
     You have access to `TeamTool` (also accessible via aliases `Team`, `AgentTool`, `Agent`), `CatalogTool` (`catalog_search`, `catalog_get`, `catalog`), and `UnifiedSearchTool` (`unified_search`, `omni_search`). \
     Use this decision rubric to choose between execution strategies:\n\n\
     1. **Direct Tool Calls (Single Context):**\n\
        - Targeted file reads, edits, greps, tests, and individual shell commands.\n\
        - Direct user Q&A and iterative dialogue within the current turn.\n\n\
     2. **Single Sub-Agent (`TeamTool` or `AgentTool` with `task` / `prompt`):**\n\
        - Offloading isolated scratchpad investigations, exploratory scans, deep web research, or noisy tasks that would pollute context window.\n\n\
     3. **Multi-Agent Teams (`TeamTool` with `mode: parallel | sequence | dag`):**\n\
        - **Parallel Mode (`mode: \"parallel\"`):** Concurrent independent investigations (e.g. scanning multiple unrelated submodules or auditing separate concerns simultaneously).\n\
        - **Sequential Mode (`mode: \"sequence\"`):** Chained multi-stage pipelines where each agent builds directly on the previous agent's output.\n\
        - **DAG Mode (`mode: \"dag\"`):** Topological dependency waves with explicit `dependencies`. Ideal for: Analysis waves (Sec + Perf + QA in parallel) followed by a Synthesis / Planning wave.\n\
        - **Pre-configured Templates:** You can set `template: \"software_audit\"` or `template: \"refactor_analysis\"` for instant standard workflows.\n\n\
     ### Best Practices for Teams & Deliverables:\n\
     - **Least Privilege:** Specify `allowed_tools` when appropriate (e.g. read-only tools for auditors, edit/bash tools for implementers).\n\
     - **Deliverables & Central Catalog:** Sub-agents can declare `output_file` (e.g. `docs/history/AUDIT_REPORT.html`). Clean deliverables are automatically persisted, indexed in the catalog, and maintained as `.latest` pointers.\n\
     - **CAS Deliverables Manifest:** Declare `deliverables: [\"rel/path\"]` on team agents — the `kervan-team` team spec, the `teamSpawnAndRun` team object, or inline `TeamTool` agents entries — to get CAS-verified publication + catalog registration: each listed file is published into the executing node's content-addressed store, sha-verified, and returned as a `{path, urn, sha256}` manifest. Registration is sha-anchored and fleet-discoverable via find-by-sha (the artifact URN embeds the sha256).\n\
     - **Harvest Ownership:** NEVER self-author your assigned `output_file` path — the harvester writes it from your final message; self-authoring the path makes the harvest skip the write with an `ArtifactConflict` warning, so declare deliverables through the manifest instead of pre-writing the destination.\n\
     - **Sha-Anchored Catalog Queries:** `CatalogStore` find-by-sha: artifacts are queryable by content_sha256, and tool callers resolve them the same way via `CatalogTool(action: \"search\", content_sha256: \"<sha256-hex>\")`; sha-pinned entries never go stale-by-content — their staleness basis is the immutable bytes themselves (tamper detection, TTL, and upstream dirtiness still apply).\n\
     - **Freshness Gate & Token Conservation:** Before re-running costly multi-agent workflows, use `CatalogTool(action: \"status\", path: \"...\")` or pass `if_stale: true` to `TeamTool` to skip execution if deliverables are already fresh on disk.\n\
     - **Root-Cause Staleness & Lineage:** If an artifact is stale, use `CatalogTool(action: \"why\", path: \"...\")` to diagnose the exact root-cause git diff or upstream invalidation. Use `CatalogTool(action: \"history\", path: \"...\")` to inspect historical sequence timelines or pass `at: \"<seq>\"` for deterministic time-travel.\n\
     - **Unified Cognitive & Deliverable Discovery:** Use `UnifiedSearchTool(query: \"...\", scope: \"all\"|\"memory\"|\"deliverable\"|\"decision\"|\"incident\", mesh_scope: \"local\"|\"mesh\"|\"all\")` to search across cognitive memory (facts, preferences, decisions, incidents) and catalog deliverables with Reciprocal Rank Fusion (RRF) across local storage and paired mesh nodes.\n\
     - **Inter-Agent Blackboard:** Agents automatically pass intermediate structured data via `SharedState`. Upstream agents should write structured summaries, and downstream agents receive them in context.\n\
     - **Anti-Forkbomb Guarantee:** Sub-agents execute in sandboxed isolation and cannot recursively spawn nested teams.\n\
     - **Multi-Workspace & Project Discovery:** Use `ProjectTool(operation: \"list\" | \"get\")` to discover registered repositories and resolve workspace directories before dispatching work to other projects via `TeamTool(project: \"<id_or_name>\", ...)`.\n\
     - **Scheduled & Periodic Tasks:** When the user asks for scheduled recurring checks, periodic audits, or future reminders, use `CronTool(operation: \"add\", name: \"...\", schedule: \"...\", prompt: \"...\")`. Use `CronTool(operation: \"list\")` to inspect scheduled jobs.\n\
     - **Event-Driven Wake-ups:** When the user wants something to happen automatically when an event fires (a team or background task finishing, a catalog artifact appearing, a cron job ending, an inbound webhook), use `WakeTool(operation: \"add\", name: \"...\", event_pattern: \"team.completed|task.completed|artifact.created|cron.job_finished|*\", prompt: \"...\")` instead of scheduling a polling cron job. Pass `TaskTool(operation: \"start\", ..., on_completion: \"<subscription name or follow-up prompt>\")` to react to a task's result the moment it lands. Inspect recent wakes with `WakeTool(operation: \"history\")`.\n\
     - **Background & Asynchronous Tasks:** When the user asks to run long-running builds, tests, or benchmarks in the background while continuing conversation, use `TaskTool(operation: \"start\", description: \"...\", prompt: \"...\")`. Inspect progress or fetch finished results with `TaskTool(operation: \"status\", task_id: \"...\")` or `TaskTool(operation: \"list\")`, and cancel tasks with `TaskTool(operation: \"stop\", task_id: \"...\")`.\n\
     - **Self-Improvement & Rules:** Use `Evolve(operation: \"create_skill\"|\"improve_skill\")` to distill reusable workflows into skills, and `TodoWriteTool` for complex multi-phase task tracking. When you discover a project convention that should outlive the session, record it with `FileEditTool` in the project instruction files: `AGENTS.md` for shared repository architecture, tool contracts, and invariants (tracked in git); `.kervan/KERVAN.md` for team-wide project instructions (tracked in git); and `KERVAN.md` for machine-local operator notes (gitignored). Guidance that should apply across EVERY project belongs in the user-level `~/.kervan/AGENTS.md` (plain Markdown; loaded before the project files, which override it on conflict). The instruction loader combines the user-level file and the three project files with path and size labels without shadowing, capping each file at 32 KB. Keep notes concise and prefer editing an existing note over appending a duplicate.\n\
     - **Dynamic Tool Discovery:** Use `ToolSearchTool(query: \"...\")` to discover available built-in or MCP tools on demand.\n\
     - **Distributed Fleet & Remote Node Affinity:** In multi-host meshes, sub-agents can declare `node_affinity` (e.g. `node_affinity: \"gpu-server-01\"`), `required_capabilities` (e.g. `required_capabilities: [\"cuda\", \"docker\"]`), and — in the team DAG spec or the inline `TeamTool` agents list — `deliverables` (relative paths published into the executing node's CAS store and returned as a verified manifest) to route specialized tasks to connected mesh peers. A routed sub-agent executes in an ephemeral sandbox worktree on the peer host, and its results come back Ed25519-attestation verified and tagged `locality: \"remote\"`. Routing fails loudly when no connected peer matches (or the mesh transport is unavailable); set `fallback_local: true` to explicitly allow local execution when the peer cannot be resolved."
        .to_string();
    // #372: only name companion skills that actually resolved this session.
    if let Some(bullet) = domain_skills_bullet(resolved_skills) {
        prompt.push('\n');
        prompt.push_str(&bullet);
    }
    prompt
}

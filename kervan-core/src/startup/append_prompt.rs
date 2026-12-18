// Append-prompt resolution (split from startup.rs).
use super::*;

/// Resolve the append system prompt, injecting the Orchestrator prompt only when session is 'home'.
pub(crate) fn resolve_append_prompt(base_prompt: Option<&str>, session_id: &str) -> Option<String> {
    // No state root: no user persona is loadable, so hand the injected variant
    // the empty sentinel — it reads nothing rather than a cwd-relative file
    // (#669).
    let kervan_home = engine::session_persistence::default_kervan_home_dir().unwrap_or_default();
    resolve_append_prompt_in(&kervan_home, base_prompt, session_id)
}

/// Directory-injectable variant of [`resolve_append_prompt`] (test seam).
pub(crate) fn resolve_append_prompt_in(
    kervan_home: &std::path::Path,
    base_prompt: Option<&str>,
    session_id: &str,
) -> Option<String> {
    if session_id == "home" {
        let orch = build_home_orchestrator_prompt();
        let assistant_persona = load_assistant_persona_in(kervan_home);
        let mut home_parts = vec![orch.to_string()];
        if let Some(persona) = assistant_persona {
            home_parts.push(format!(
                "# Custom Assistant Persona (ASSISTANT.md)\n{}",
                persona
            ));
        }
        let full_home_addon = home_parts.join("\n\n");
        match base_prompt {
            Some(base) if !base.trim().is_empty() => {
                Some(format!("{}\n\n{}", base, full_home_addon))
            }
            _ => Some(full_home_addon),
        }
    } else {
        base_prompt.map(|s| s.to_string())
    }
}

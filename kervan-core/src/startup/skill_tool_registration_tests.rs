//! skill_tool_registration_tests (split from startup.rs).
//! #332: registration decisions for the Skill tool live in the pure
//! helper [`skill_tool_for_registry`], so both branches — omit when nothing
//! is discoverable, enum-constrain when something is — are pinned here
//! without standing up the full registry. Hermetic: no discovery runs, the
//! name list is injected and the (#329) trust cell is seeded with
//! `TrustGateConfig::default()`, which is shadow mode.

use super::*;
use tools::Tool;

/// #329: the registry helper takes the shared swappable trust cell, so the
/// tests seed a one-off cell exactly as the daemon's startup does.
fn shadow_cell() -> tools::builtins::SkillTrustCell {
    tools::builtins::trust_cell(Some(engine::trust::TrustGateConfig::default()))
}

/// #334: the registry helper also takes the shared activated-skill-dir
/// cell; seed an empty one exactly as `main` does at startup.
fn script_dirs() -> tools::builtins::SkillScriptDirs {
    tools::builtins::script_dirs_cell()
}

/// #332 (a): zero discoverable skills ⇒ the Skill tool is NOT registered.
/// Pre-#332 it was pushed unconditionally, so every request carried a tool
/// whose parameters could not match anything on this workspace.
#[test]
fn no_discoverable_skills_omits_the_skill_tool() {
    let cell = shadow_cell();
    let dirs = script_dirs();
    let tool = skill_tool_for_registry("/tmp", &[], &cell, &dirs);
    assert!(
        tool.is_none(),
        "an empty discovery result must not register the Skill tool"
    );
}

/// #332 (b): discovered names become the `skill` parameter's schema
/// `enum` — exactly those names plus the `__list__` meta-command — so a
/// hallucinated skill name is unrepresentable in the tool call instead of
/// costing a round trip on the not-found envelope.
#[test]
fn discovered_names_become_the_skill_parameter_enum() {
    let names = vec!["alpha".to_string(), "beta".to_string()];
    let cell = shadow_cell();
    let dirs = script_dirs();
    let tool = skill_tool_for_registry("/tmp", &names, &cell, &dirs)
        .expect("non-empty discovery result ⇒ Skill tool registered");

    let schema = tool.input_schema();
    assert_eq!(schema.schema_type, "object");
    assert_eq!(
        schema.required,
        Some(vec!["skill".to_string()]),
        "the parameter stays required"
    );
    let props = schema.properties.expect("properties present");
    let allowed: Vec<String> = props["skill"]["enum"]
        .as_array()
        .expect("enum array present once names are known")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        allowed,
        vec![
            "alpha".to_string(),
            "beta".to_string(),
            "__list__".to_string()
        ],
        "enum carries the discovered names verbatim, then the meta-command"
    );
    // The enum is closed: a name outside the discovered set is not
    // representable (the trust-gate snapshot is what populated the list).
    assert!(
        !allowed.iter().any(|n| n == "gamma"),
        "undiscovered names must not leak into the enum"
    );
    // Still a plain string property — the enum is an ADDITION.
    assert_eq!(props["skill"]["type"], "string");
    // Design decision (a) of #332: the parameter is `skill`, not the
    // `name` the issue text used; pin it so a rename cannot slip through.
    assert!(
        props.get("name").is_none(),
        "the parameter must remain `skill`: {props}"
    );
}

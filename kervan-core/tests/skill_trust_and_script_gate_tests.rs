//! Integration tests for the skills subsystem: script-execution gate policy,
//! trust snapshot re-seeding, and scan-root precedence (#351, #361).

use kervan_core::discovery::skills::{
    resolve_skill_with_home, SkillResolution, ORIGIN_AGENTS, ORIGIN_KERVAN,
};
use kervan_core::engine::query_engine::NoopProgressSender;
use kervan_core::engine::trust::{self, TrustGateConfig, TrustGrantVia, TrustScope};
#[cfg(unix)]
use kervan_core::tools::builtins::skill_tool::SkillScriptDirs;
use kervan_core::tools::builtins::skill_tool::{SkillTool, SkillTrustCell};
#[cfg(unix)]
use kervan_core::tools::skill_script_policy::{
    skill_script_dir_allowed, skill_script_forbidden_flag,
};
use kervan_core::tools::{Tool, ToolContext, ToolResult};
use serde_json::json;
#[cfg(unix)]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tempfile::tempdir;

#[cfg(unix)]
fn bash_input(command: &str) -> serde_json::Value {
    json!({ "command": command })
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

/// Helper to write a directory-format skill
async fn write_skill(dir: &Path, name: &str, desc: &str) -> PathBuf {
    let skill_dir = dir.join(name);
    tokio::fs::create_dir_all(&skill_dir).await.unwrap();
    let skill_file = skill_dir.join("SKILL.md");
    tokio::fs::write(
        &skill_file,
        format!("---\nname: {name}\ndescription: {desc}\n---\n\n# {name}\nBody\n"),
    )
    .await
    .unwrap();
    skill_dir
}

// ══════════════════════════════════════════════════════════════════════
// 1. Script-execution gating: forbidden metacharacters & flags (#361)
// ══════════════════════════════════════════════════════════════════════

#[cfg(unix)]
#[tokio::test]
async fn script_execution_gate_forbids_metachars_and_permits_safe_commands() {
    let tmp = tempdir().unwrap();
    let script_dir = tmp.path().join("my-skill");
    tokio::fs::create_dir_all(&script_dir).await.unwrap();
    let script_path = script_dir.join("run.sh");
    tokio::fs::write(&script_path, "#!/bin/sh\necho ok\n")
        .await
        .unwrap();

    let cell: SkillScriptDirs = Arc::new(RwLock::new(HashSet::from([script_dir.clone()])));
    let dirs = Some(&cell);

    // 17 forbidden family members from SKILL_SCRIPT_FORBIDDEN
    let forbidden_samples = [
        (";", format!("sh {} ; echo 1", script_path.display())),
        ("|", format!("sh {} | cat", script_path.display())),
        ("&", format!("sh {} &", script_path.display())),
        ("&&", format!("sh {} && true", script_path.display())),
        ("||", format!("sh {} || false", script_path.display())),
        ("$", format!("sh {} $FOO", script_path.display())),
        ("$(", format!("sh {} $(id)", script_path.display())),
        ("`", format!("sh {} `id`", script_path.display())),
        (">", format!("sh {} > out.txt", script_path.display())),
        ("<", format!("sh {} < in.txt", script_path.display())),
        ("{", format!("sh {} {{a,b}}", script_path.display())),
        ("}", format!("sh {} test}}", script_path.display())),
        ("(", format!("( {} )", script_path.display())),
        (")", format!("sh {} )", script_path.display())),
        (
            "\\",
            format!("sh {} line\\ continuation", script_path.display()),
        ),
        ("\n", format!("sh {}\necho escape", script_path.display())),
        ("\r", format!("sh {}\recho escape", script_path.display())),
    ];

    for (desc, cmd) in &forbidden_samples {
        assert!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input(cmd)).is_none(),
            "metacharacter '{desc}' must be refused by skill-script allowance: '{cmd}'"
        );
    }

    // Forbidden flag tests
    let forbidden_flags = ["-c", "-xc", "-lc", "-ec", "--command", "--command=test"];
    for flag in &forbidden_flags {
        assert!(
            skill_script_forbidden_flag(flag),
            "flag '{flag}' must be identified as forbidden"
        );
        let cmd = format!("bash {flag} 'echo test' {}", script_path.display());
        assert!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&cmd)).is_none(),
            "forbidden flag '{flag}' must be refused by skill-script allowance: '{cmd}'"
        );
    }

    // Matching safe variants must pass
    let safe_samples = [
        format!("sh {}", script_path.display()),
        format!("sh {} --flag", script_path.display()),
        format!("sh {} arg1 arg2", script_path.display()),
        format!("python3 {} --opt value", script_path.display()),
    ];

    for cmd in &safe_samples {
        let allowed = skill_script_dir_allowed(true, dirs, "Bash", &bash_input(cmd));
        assert!(
            allowed.is_some(),
            "safe command must be permitted by skill-script allowance: '{cmd}'"
        );
    }
}

// ══════════════════════════════════════════════════════════════════════
// 2. Trust snapshot re-seed without restart (#361)
// ══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn trust_snapshot_reseed_flips_visibility_on_revoke_and_regrant() {
    let tmp = tempdir().unwrap();
    let ws_root = tmp.path();
    let project_skill_dir = ws_root.join(".kervan").join("skills");
    write_skill(
        &project_skill_dir,
        "gated-reseed",
        "Project skill subject to reseed",
    )
    .await;

    let trusted_entry = trust::build_entry(ws_root, TrustScope::ReadOnly, TrustGrantVia::Cli);
    let cell: SkillTrustCell = Arc::new(RwLock::new(Some(TrustGateConfig {
        enabled: true,
        allow_skill_scripts: false,
        trusted_workspaces: vec![trusted_entry.clone()],
    })));

    let tool = SkillTool::new(ws_root.to_path_buf())
        .with_trust_gate_cell(Arc::clone(&cell))
        .with_known_names(vec!["gated-reseed".to_string(), "__list__".to_string()]);

    // 1. Initial state: workspace is trusted -> activation succeeds
    let res1 = call_skill(&tool, "gated-reseed").await;
    assert!(!res1.is_error, "activation under trust grant must succeed");
    assert_eq!(res1.data["success"], true);
    assert!(res1.data["content"]
        .as_str()
        .unwrap()
        .contains("gated-reseed"));

    // 2. Revoke trust: update the shared cell (simulates daemon trust revoke / reload)
    {
        let mut guard = cell.write().unwrap();
        *guard = Some(TrustGateConfig {
            enabled: true,
            allow_skill_scripts: false,
            trusted_workspaces: vec![],
        });
    }

    // Live snapshot is re-seeded immediately: activation must now fail closed
    let res2 = call_skill(&tool, "gated-reseed").await;
    assert!(
        res2.is_error,
        "activation after trust revoke must fail closed"
    );
    assert_eq!(res2.data["success"], false);
    let err_msg = res2.data["error"].as_str().unwrap();
    assert!(
        err_msg.contains("blocked by the workspace trust gate"),
        "error must name trust gate: {err_msg}"
    );
    assert!(
        err_msg.contains("kervan trust add"),
        "error must provide remediation command: {err_msg}"
    );

    // List command also hides the untrusted project skill
    let list_res = call_skill(&tool, "__list__").await;
    assert!(!list_res.is_error);
    assert!(
        !list_res.data["content"]
            .as_str()
            .unwrap()
            .contains("gated-reseed"),
        "untrusted project skill must disappear from __list__ on revoke"
    );

    // 3. Re-grant trust: update shared cell again
    {
        let mut guard = cell.write().unwrap();
        *guard = Some(TrustGateConfig {
            enabled: true,
            allow_skill_scripts: false,
            trusted_workspaces: vec![trusted_entry],
        });
    }

    let res3 = call_skill(&tool, "gated-reseed").await;
    assert!(
        !res3.is_error,
        "re-grant must restore activation capability"
    );
    assert_eq!(res3.data["success"], true);
}

// ══════════════════════════════════════════════════════════════════════
// 3. Scan-root precedence pinning (#361)
// ══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn scan_root_precedence_matrix_pins_shadow_order() {
    let ws = tempdir().unwrap();
    let home = tempdir().unwrap();

    let ws_path = ws.path();
    let home_path = home.path();

    // 1. Setup all 4 personal tiers with same skill name "target"
    let proj_kervan = ws_path.join(".kervan").join("skills");
    let proj_agents = ws_path.join(".agents").join("skills");
    let user_kervan = home_path.join(".kervan").join("skills");
    let user_agents = home_path.join(".agents").join("skills");

    write_skill(&proj_kervan, "target", "1: project .kervan").await;
    write_skill(&proj_agents, "target", "2: project .agents").await;
    write_skill(&user_kervan, "target", "3: user .kervan").await;
    write_skill(&user_agents, "target", "4: user .agents").await;

    // Also a plugin skill
    let plugin_skills = ws_path
        .join(".kervan")
        .join("plugins")
        .join("plug_x")
        .join("skills");
    write_skill(&plugin_skills, "plug-feature", "plugin skill").await;

    // Step 1: All present -> project .kervan wins
    let r1 = resolve_skill_with_home(ws_path, Some(home_path), None, "target")
        .await
        .unwrap();
    match r1 {
        SkillResolution::Active(s) => {
            assert_eq!(s.origin, ORIGIN_KERVAN);
            assert_eq!(s.description.as_deref(), Some("1: project .kervan"));
        }
        _ => panic!("unexpected resolution"),
    }

    // Step 2: Remove project .kervan -> project .agents wins
    tokio::fs::remove_dir_all(proj_kervan.join("target"))
        .await
        .unwrap();
    let r2 = resolve_skill_with_home(ws_path, Some(home_path), None, "target")
        .await
        .unwrap();
    match r2 {
        SkillResolution::Active(s) => {
            assert_eq!(s.origin, ORIGIN_AGENTS);
            assert_eq!(s.description.as_deref(), Some("2: project .agents"));
        }
        _ => panic!("unexpected resolution"),
    }

    // Step 3: Remove project .agents -> user .kervan wins
    tokio::fs::remove_dir_all(proj_agents.join("target"))
        .await
        .unwrap();
    let r3 = resolve_skill_with_home(ws_path, Some(home_path), None, "target")
        .await
        .unwrap();
    match r3 {
        SkillResolution::Active(s) => {
            assert_eq!(s.origin, ORIGIN_KERVAN);
            assert_eq!(s.description.as_deref(), Some("3: user .kervan"));
        }
        _ => panic!("unexpected resolution"),
    }

    // Step 4: Remove user .kervan -> user .agents wins
    tokio::fs::remove_dir_all(user_kervan.join("target"))
        .await
        .unwrap();
    let r4 = resolve_skill_with_home(ws_path, Some(home_path), None, "target")
        .await
        .unwrap();
    match r4 {
        SkillResolution::Active(s) => {
            assert_eq!(s.origin, ORIGIN_AGENTS);
            assert_eq!(s.description.as_deref(), Some("4: user .agents"));
        }
        _ => panic!("unexpected resolution"),
    }

    // Step 5: Plugin skill resolves cleanly
    let r_plug = resolve_skill_with_home(ws_path, Some(home_path), None, "plug-feature")
        .await
        .unwrap();
    match r_plug {
        SkillResolution::Active(s) => {
            assert_eq!(s.name, "plug-feature");
            assert_eq!(s.source, "plugin:plug_x");
        }
        _ => panic!("unexpected plugin resolution"),
    }
}

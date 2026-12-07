//! kervan-team — Kervan Multi-Agent Team Runner & Cockpit
//!
//! CLI for validating and executing multi-agent workflows,
//! with natural-language intent matching, offline DAG tooling,
//! and live daemon cockpit streaming with interactive checkpoint gates.
//!
//! ## Usage
//!
//! ```bash
//! # Natural language intent matching (offline)
//! ./target/release/kervan-team match "帮我代码审查"
//!
//! # Interactive REPL (offline)
//! ./target/release/kervan-team repl
//!
//! # Direct DAG tools (offline)
//! ./target/release/kervan-team validate my_workflow.json
//! ./target/release/kervan-team dot my_workflow.json | dot -Tpng -o graph.png
//!
//! # Live Cockpit execution via daemon (with fallback)
//! ./target/release/kervan-team run my_workflow.json --step
//!
//! # Attach to ongoing team on daemon
//! ./target/release/kervan-team attach <team-id>
//! ```

use std::io::Write;

use kervan_core::brand;
use kervan_core::team_cli::*;

#[tokio::main]
async fn main() {
    let raw_args: Vec<String> = std::env::args().collect();

    // Same process-wide subscriber as kervan-core so config/memory warnings reach stderr.
    kervan_core::logging::init();

    if raw_args.len() < 2 {
        print_usage();
        std::process::exit(1);
    }

    let mut step_by_step = false;
    let mut if_stale = false;
    let mut output_path: Option<String> = None;
    let mut args: Vec<String> = Vec::new();
    let mut i = 0;
    while i < raw_args.len() {
        let arg = &raw_args[i];
        if arg == "--version" || arg == "-V" {
            // Unified version payload shared with kervan-core (issue #232):
            // CalVer base plus the git-describe build suffix.
            println!("{} {}", brand::BIN_TEAM, brand::display_version());
            std::process::exit(0);
        } else if arg == "--step" || arg == "-s" {
            step_by_step = true;
            i += 1;
        } else if arg == "--if-stale" {
            if_stale = true;
            i += 1;
        } else if arg == "--output" || arg == "-o" {
            match flag_value(&raw_args, arg, i) {
                Ok(val) => {
                    output_path = Some(val);
                    i += 2;
                }
                Err(e) => {
                    eprintln!("Error: {}.", e);
                    std::process::exit(1);
                }
            }
        } else if let Some(val) = arg.strip_prefix("--output=") {
            if val.is_empty() {
                eprintln!("Error: '{}' requires a non-empty path value.", arg);
                std::process::exit(1);
            }
            output_path = Some(val.to_string());
            i += 1;
        } else if let Some(val) = arg.strip_prefix("-o=") {
            if val.is_empty() {
                eprintln!("Error: '{}' requires a non-empty path value.", arg);
                std::process::exit(1);
            }
            output_path = Some(val.to_string());
            i += 1;
        } else if arg == "--help" || arg == "-h" {
            // Flow through into the positional vector so the command match
            // below keeps handling it exactly as before.
            args.push(arg.clone());
            i += 1;
        } else if arg.starts_with('-') {
            // Fail closed (the 11th former swallow site): unknown top-level
            // flags used to be pushed into the positional vector, where
            // `run` would silently join them into its free-form target.
            eprintln!(
                "{}",
                unknown_flag_err(
                    arg,
                    &[
                        "--version",
                        "-V",
                        "--help",
                        "-h",
                        "--step",
                        "-s",
                        "--if-stale",
                        "--output",
                        "-o",
                        "--output=<path>",
                        "-o=<path>",
                    ]
                )
            );
            std::process::exit(1);
        } else {
            args.push(arg.clone());
            i += 1;
        }
    }

    if args.len() < 2 {
        print_usage();
        std::process::exit(1);
    }

    let command = &args[1];

    let result = match command.as_str() {
        "help" | "--help" | "-h" => {
            print_usage();
            return;
        }
        "match" => {
            if args.len() < 3 {
                eprintln!("Usage: kervan-team match \"your natural language query\"");
                std::process::exit(1);
            }
            cmd_match(&args[2..].join(" "))
        }
        "repl" => cmd_repl(),
        "validate" | "dot" => {
            if args.len() < 3 {
                eprintln!("Usage: kervan-team {} <dag-file.json>", command);
                std::process::exit(1);
            }
            let dag_path = &args[2];
            match command.as_str() {
                "validate" => cmd_validate(dag_path),
                "dot" => cmd_dot(dag_path),
                _ => unreachable!(),
            }
        }
        "run" => {
            if args.len() < 3 {
                eprintln!(
                    "Usage: kervan-team run <dag-file.json | task-prompt> [--step] [--output <path>] [--if-stale]"
                );
                std::process::exit(1);
            }
            let target = &args[2..].join(" ");
            cmd_run(target, step_by_step, output_path.as_deref(), if_stale).await
        }
        "attach" => {
            if args.len() < 3 {
                eprintln!("Usage: kervan-team attach <team-id>");
                std::process::exit(1);
            }
            let team_id = &args[2];
            cmd_attach(team_id).await
        }
        "explore" => {
            if args.len() < 3 {
                eprintln!("Usage: kervan-team explore <urn_or_path> [--db <path>]");
                std::process::exit(1);
            }
            cmd_catalog_explore(&args[2..]).await
        }
        "decisions" => cmd_decisions(&args[2..]).await,
        "catalog" => {
            if args.len() < 3 {
                eprintln!(
                    "Usage: kervan-team catalog <list|inspect|get|history|why|explore|status|sync|prune|tail|fleet|extract-decisions|decisions> [options]"
                );
                std::process::exit(1);
            }
            let subcmd = &args[2];
            cmd_catalog(subcmd, &args[3..]).await
        }
        _ => {
            eprintln!("Unknown command: '{}'\n{}", command, USAGE);
            std::process::exit(1);
        }
    };

    match result {
        Ok(()) => {
            // Best-effort: every real failure above already propagated with `?`, so
            // a consumer that closed the pipe early (`| head`, `| grep -q`) must not
            // turn successful work into a broken-pipe panic here. Body-write errors
            // exit 1; losing only this footer exits 0.
            let _ = writeln!(std::io::stdout(), "\n✨ Done.");
        }
        Err(e) => {
            eprintln!("\n❌ Error: {}", e);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kervan_core::engine::team::events::TeamEvent;
    use kervan_core::engine::team::types::TeamMode;
    use kervan_core::ipc::server::IpcConnection;
    use std::sync::Arc;

    /// Serializes every test that mutates XDG_RUNTIME_DIR: env vars are
    /// process-global state while libtest runs tests on parallel OS threads,
    /// so unsynchronized set/remove raced other tests' socket resolution.
    /// Tokio's async Mutex (unlike std's) is designed to be held across the
    /// awaits these tests perform, and releases automatically on panic.
    static ENV_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();

    async fn env_lock() -> tokio::sync::MutexGuard<'static, ()> {
        ENV_LOCK
            .get_or_init(|| tokio::sync::Mutex::new(()))
            .lock()
            .await
    }

    /// Save/restore for the client socket-resolution env vars, so the
    /// offline client tests (cmd_run, cmd_catalog_status) cannot leak their
    /// pins (#910).
    /// `XDG_RUNTIME_DIR` relocates the endpoint on unix only;
    /// `KERVAN_DAEMON_SOCKET` relocates it everywhere — on Windows the pipe
    /// name derives from the socket file name alone (`paths::pipe_suffix`),
    /// which is why XDG alone never moved it and these tests reached the
    /// machine-global daemon pipe of an installed service. The pinned name
    /// is unique per process, so its pipe has no listener and the connect
    /// fails cleanly into cmd_run's offline fallback. Hold under
    /// `env_lock()`; the guard's Drop restores synchronously (plain env
    /// state, nothing async to wait for).
    struct SocketEnvPin {
        prev_xdg: Option<String>,
        prev_pin: Option<String>,
    }

    impl Drop for SocketEnvPin {
        fn drop(&mut self) {
            match self.prev_xdg.take() {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
            match self.prev_pin.take() {
                Some(v) => std::env::set_var("KERVAN_DAEMON_SOCKET", v),
                None => std::env::remove_var("KERVAN_DAEMON_SOCKET"),
            }
        }
    }

    fn pin_offline_daemon_socket(temp_dir: &std::path::Path) -> SocketEnvPin {
        let pin = SocketEnvPin {
            prev_xdg: std::env::var("XDG_RUNTIME_DIR").ok(),
            prev_pin: std::env::var("KERVAN_DAEMON_SOCKET").ok(),
        };
        std::env::set_var("XDG_RUNTIME_DIR", temp_dir);
        std::env::set_var(
            "KERVAN_DAEMON_SOCKET",
            temp_dir.join(format!("kervan-offline-{}.sock", std::process::id())),
        );
        pin
    }

    #[test]
    fn test_resolve_dag_path_success() {
        let path = resolve_dag_path("software_audit_dag.json");
        assert!(path.is_ok());
    }

    #[test]
    fn test_resolve_dag_path_not_found() {
        let path = resolve_dag_path("definitely_non_existent_dag_file.json");
        assert!(path.is_err());
        assert!(path.unwrap_err().contains("Cannot find DAG file"));
    }

    #[test]
    fn test_load_registry_success() {
        let registry = load_registry();
        assert!(registry.is_ok());
        let entries = registry.unwrap();
        assert!(!entries.is_empty());
    }

    #[test]
    fn test_load_dag_success() {
        let path = resolve_dag_path("software_audit_dag.json").unwrap();
        let team = load_dag(&path);
        assert!(team.is_ok());
        let team = team.unwrap();
        assert_eq!(team.mode, TeamMode::Dag);
    }

    #[test]
    fn test_load_dag_not_found() {
        let res = load_dag("non_existent_file.json");
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("Cannot read"));
    }

    #[test]
    fn test_load_dag_wrong_mode() {
        use std::io::Write;
        let mut temp_file = tempfile::NamedTempFile::new().unwrap();
        let invalid_json = r#"{
            "id": "test-team",
            "mode": "sequence",
            "created_at": "2025-01-01T00:00:00Z",
            "task": "test task",
            "agents": []
        }"#;
        temp_file.write_all(invalid_json.as_bytes()).unwrap();
        let res = load_dag(temp_file.path().to_str().unwrap());
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(err.contains("Expected mode 'dag'"));
    }

    #[test]
    fn test_load_dag_invalid_json() {
        use std::io::Write;
        let mut temp_file = tempfile::NamedTempFile::new().unwrap();
        let invalid_json = r#"{ invalid json }"#;
        temp_file.write_all(invalid_json.as_bytes()).unwrap();
        let res = load_dag(temp_file.path().to_str().unwrap());
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("Invalid DAG JSON"));
    }

    #[test]
    fn test_match_intent() {
        let registry = vec![DagRegistryEntry {
            intent: "code_audit".to_string(),
            dag_file: "software_audit_dag.json".to_string(),
            display_name: "Code Audit".to_string(),
            description: "Audit code".to_string(),
            trigger_phrases: vec!["audit code".to_string(), "审查代码".to_string()],
            keywords: vec!["audit".to_string(), "review".to_string()],
            expected_duration: "5m".to_string(),
            estimated_cost: "$1".to_string(),
        }];

        let results = match_intent("审查代码", &registry);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].entry.intent, "code_audit");

        let no_results = match_intent("completely unrelated query xyz", &registry);
        assert!(no_results.is_empty());
    }

    #[test]
    fn test_cmd_validate_success() {
        let path = resolve_dag_path("software_audit_dag.json").unwrap();
        let res = cmd_validate(&path);
        assert!(res.is_ok());
    }

    #[test]
    fn test_cmd_validate_with_bare_name() {
        let res = cmd_validate("software_audit_dag.json");
        assert!(res.is_ok());
    }

    #[test]
    fn test_cmd_dot_success() {
        let path = resolve_dag_path("software_audit_dag.json").unwrap();
        let res = cmd_dot(&path);
        assert!(res.is_ok());
    }

    #[test]
    fn test_cmd_dot_with_bare_name() {
        let res = cmd_dot("software_audit_dag.json");
        assert!(res.is_ok());
    }

    #[tokio::test]
    async fn test_cmd_run_fallback_success() {
        let _env_guard = env_lock().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let _socket_env = pin_offline_daemon_socket(temp_dir.path());

        let path = resolve_dag_path("software_audit_dag.json").unwrap();
        let res = cmd_run(&path, false, Some(temp_dir.path().to_str().unwrap()), false).await;

        assert!(res.is_ok());
    }

    #[tokio::test]
    async fn test_cmd_run_if_stale_not_skipped_when_missing() {
        let _env_guard = env_lock().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let _socket_env = pin_offline_daemon_socket(temp_dir.path());

        let path = resolve_dag_path("software_audit_dag.json").unwrap();
        // Since leaf artifact does not exist in catalog/disk, it will run fallback and succeed
        let res = cmd_run(&path, false, Some(temp_dir.path().to_str().unwrap()), true).await;

        assert!(res.is_ok());
    }

    #[tokio::test]
    async fn test_cmd_run_if_stale_skipped_when_fresh() {
        let _env_guard = env_lock().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let cat_file = temp_dir.path().join("catalog.jsonl");

        let store = kervan_core::engine::catalog::CatalogStore::open(&cat_file)
            .await
            .unwrap();

        // Create a dummy report file on disk
        let report_path = temp_dir.path().join("report.html");
        std::fs::write(&report_path, "<html>audit deliverable</html>").unwrap();

        let content_bytes = b"<html>audit deliverable</html>";
        let sha = kervan_core::engine::catalog::IndexEntry::compute_sha256(content_bytes);
        let entry = kervan_core::engine::catalog::IndexEntry {
            urn: "urn:kervan:artifact:test:report".to_string(),
            category: kervan_core::engine::catalog::IndexCategory::Artifact,
            name: "Audit Report".to_string(),
            relative_path: report_path.clone(),
            content_hash: sha,
            size_bytes: 31,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            provenance: kervan_core::engine::catalog::Provenance::default(),
            metadata: serde_json::json!({}),
        };
        store.insert(entry).await.unwrap();

        // Create a minimal DAG where the leaf has output_file = report_path.
        // Built via serde_json so a Windows path (`C:\Users\...`) is escaped
        // correctly: format! interpolation emitted raw `\U` sequences, which
        // is invalid JSON and failed load_dag before freshness even ran.
        let dag_json = serde_json::json!({
            "id": "test-fresh-dag",
            "name": "Fresh DAG",
            "task": "Test task",
            "mode": "dag",
            "created_at": "2026-09-12T00:00:00Z",
            "agents": [
                {
                    "id": "reporter",
                    "name": "Reporter",
                    "prompt": "generate report",
                    "status": "pending",
                    "dependencies": [],
                    "output_file": report_path.to_string_lossy()
                }
            ]
        })
        .to_string();
        let dag_file = temp_dir.path().join("dag.json");
        std::fs::write(&dag_file, dag_json).unwrap();

        // Pin the fresh-skip verdict through the seam directly: cmd_run_in's
        // stdout cannot be captured, so the skip path is asserted here. The
        // cataloged deliverable must be reported fresh, and a missing output
        // file must NOT produce a skip verdict.
        let team = load_dag(dag_file.to_str().unwrap()).unwrap();
        let fresh = detect_fresh_skip(&team, Some(&cat_file)).await;
        assert_eq!(
            fresh,
            vec![report_path.to_string_lossy().to_string()],
            "the cataloged deliverable must be reported fresh (skip verdict)"
        );
        let mut stale_team = team.clone();
        stale_team.agents[0].output_file = Some(
            temp_dir
                .path()
                .join("missing.html")
                .to_string_lossy()
                .to_string(),
        );
        let not_fresh = detect_fresh_skip(&stale_team, Some(&cat_file)).await;
        assert!(
            not_fresh.is_empty(),
            "a missing deliverable must not produce a skip verdict"
        );

        let _socket_env = pin_offline_daemon_socket(temp_dir.path());

        // Run with if_stale=true and custom catalog_path
        let res = cmd_run_in(
            dag_file.to_str().unwrap(),
            false,
            None,
            true,
            Some(&cat_file),
        )
        .await;

        assert!(res.is_ok());

        // Test catalog status subcommand with path override
        let status_res =
            cmd_catalog_status_in(report_path.to_str().unwrap(), Some(&cat_file)).await;
        assert!(status_res.is_ok());
    }

    #[tokio::test]
    async fn test_cmd_catalog_status_not_found() {
        // Pin the endpoint like the cmd_run tests: cmd_catalog_status dials
        // the daemon through connect_to_daemon() when no explicit store is
        // given, and an unpinned call would reach the machine-global pipe of
        // an installed service (#910). The daemon answers an unknown URN
        // with an ErrorResponse, so both paths end in Err — but offline is
        // the deterministic one to assert on.
        let _env_guard = env_lock().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let _socket_env = pin_offline_daemon_socket(temp_dir.path());
        let res = cmd_catalog_status("urn:kervan:artifact:nonexistent:123").await;
        assert!(res.is_err());
    }

    #[test]
    fn test_agent_error_when_missing() {
        let path = resolve_dag_path("software_audit_dag.json").unwrap();
        let team = load_dag(&path).unwrap();
        let err = team
            .get_agent("missing-agent-id")
            .ok_or_else(|| format!("Agent '{}' not found in team", "missing-agent-id"));
        assert!(err.is_err());
        assert_eq!(
            err.unwrap_err(),
            "Agent 'missing-agent-id' not found in team"
        );
    }

    #[tokio::test]
    async fn test_resolve_daemon_socket_returns_path() {
        // Reads KERVAN_DAEMON_SOCKET, so it must hold the env lock like the
        // pinning tests — an unpinned read could see another test's override.
        let _env_guard = env_lock().await;
        let p = resolve_daemon_socket();
        assert!(p.is_some());
        let path = p.unwrap();
        assert!(path.to_string_lossy().contains("kervan.sock"));
    }

    #[tokio::test]
    async fn test_resolve_daemon_socket_override_wins_verbatim() {
        let _env_guard = env_lock().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let pin = temp_dir.path().join("kervan-override-probe.sock");
        let prev = std::env::var("KERVAN_DAEMON_SOCKET").ok();
        std::env::set_var("KERVAN_DAEMON_SOCKET", &pin);
        let pinned = resolve_daemon_socket();
        // Blank reads as unset — a whitespace-padded value must not fork the
        // resolution (same rule as KERVAN_SOCKET_DIR).
        std::env::set_var("KERVAN_DAEMON_SOCKET", "   ");
        let blank = resolve_daemon_socket();
        match prev {
            Some(v) => std::env::set_var("KERVAN_DAEMON_SOCKET", v),
            None => std::env::remove_var("KERVAN_DAEMON_SOCKET"),
        }
        let default = resolve_daemon_socket();
        assert_eq!(pinned, Some(pin), "the override must win verbatim");
        assert_eq!(blank, default, "blank override must behave like unset");
    }

    #[test]
    fn test_cockpit_renderer_event_formatting() {
        let mut renderer = CockpitRenderer::new();
        assert_eq!(renderer.team_id, None);

        let event = TeamEvent::Started {
            team_id: "team-test-1".to_string(),
            mode: "dag".to_string(),
            agent_count: 3,
            wave_count: 2,
        };
        renderer.render_event(&event);
        assert_eq!(renderer.team_id, Some("team-test-1".to_string()));

        let progress = TeamEvent::AgentProgress {
            team_id: "team-test-1".to_string(),
            agent_id: "auditor".to_string(),
            status: "running".to_string(),
            current_tool: Some("bash".to_string()),
            turns: 1,
        };
        renderer.render_event(&progress);

        let completed = TeamEvent::AgentCompleted {
            team_id: "team-test-1".to_string(),
            agent_id: "auditor".to_string(),
            success: true,
            tokens: 150,
            duration_ms: 500,
        };
        renderer.render_event(&completed);
    }

    #[tokio::test]
    async fn test_cmd_catalog_subcommands_syntax() {
        let res = cmd_catalog("unknown_subcommand", &[]).await;
        assert!(res.is_err());
        assert!(res.unwrap_err().contains(
            "Valid subcommands: list, inspect, get, history, why, status, sync, prune, tail, explore, fleet, extract-decisions, decisions"
        ));

        // Test fleet with empty registry override
        let temp_dir = tempfile::tempdir().unwrap();
        let reg_file = temp_dir.path().join("projects.json");
        let registry =
            Arc::new(kervan_core::engine::projects::ProjectRegistry::new_with_path(reg_file));
        let fleet_res = cmd_catalog_fleet_in(&[], Some(registry.clone())).await;
        assert!(fleet_res.is_ok());
        let fleet_json_res = cmd_catalog_fleet_in(&["--json".to_string()], Some(registry)).await;
        assert!(fleet_json_res.is_ok());

        let inspect_err = cmd_catalog("inspect", &[]).await;
        assert!(inspect_err.is_err());
        assert!(inspect_err
            .unwrap_err()
            .contains("Usage: kervan-team catalog inspect"));

        let history_err = cmd_catalog("history", &[]).await;
        assert!(history_err.is_err());
        assert!(history_err
            .unwrap_err()
            .contains("Usage: kervan-team catalog history"));

        let why_err = cmd_catalog("why", &[]).await;
        assert!(why_err.is_err());
        assert!(why_err
            .unwrap_err()
            .contains("Usage: kervan-team catalog why"));

        let explore_err = cmd_catalog("explore", &[]).await;
        assert!(explore_err.is_err());
        assert!(explore_err
            .unwrap_err()
            .contains("Usage: kervan-team catalog explore"));

        let status_err = cmd_catalog("status", &[]).await;
        assert!(status_err.is_err());
        assert!(status_err
            .unwrap_err()
            .contains("Usage: kervan-team catalog status"));

        let tail_from_err = cmd_catalog("tail", &["--from".into()]).await;
        assert!(tail_from_err.is_err());
        assert!(tail_from_err
            .unwrap_err()
            .contains("'--from' requires a value"));

        let tail_limit_err = cmd_catalog("tail", &["--limit".into()]).await;
        assert!(tail_limit_err.is_err());
        assert!(tail_limit_err
            .unwrap_err()
            .contains("'--limit' requires a value"));

        // Prune options syntax
        let prune_res = cmd_catalog(
            "prune",
            &["--dry-run".into(), "--older-than".into(), "7d".into()],
        )
        .await;
        assert!(prune_res.is_ok());

        assert_eq!(parse_duration_to_days("7d").unwrap(), 7);
        assert_eq!(parse_duration_to_days("2w").unwrap(), 14);
        assert_eq!(parse_duration_to_days("24h").unwrap(), 1);
        assert_eq!(parse_duration_to_days("30").unwrap(), 30);
    }

    #[test]
    fn test_format_event_record() {
        let payload =
            r#"{"entry":{"urn":"urn:kervan:doc:myproj:spec","relative_path":"docs/spec.md"}}"#;
        let formatted = format_event_record(
            5,
            "2026-10-05T01:00:00Z",
            "catalog.entry_created",
            "entry/urn:kervan:doc:myproj:spec",
            1,
            payload,
        );
        assert!(formatted.contains("[    5]"));
        assert!(formatted.contains("catalog.entry_created"));
        assert!(formatted.contains("docs/spec.md"));
    }

    #[tokio::test]
    async fn test_cmd_decisions_empty() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mem_file = temp_dir.path().join("memory.jsonl");
        let res = cmd_decisions(&["--project".into(), mem_file.to_str().unwrap().into()]).await;
        assert!(res.is_ok());

        let res_json = cmd_decisions(&[
            "--project".into(),
            mem_file.to_str().unwrap().into(),
            "--json".into(),
        ])
        .await;
        assert!(res_json.is_ok());
    }

    #[tokio::test]
    async fn test_cmd_decisions_list_and_filter() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mem_file = temp_dir.path().join("memory.jsonl");
        let store = kervan_core::engine::memory::MemoryStore::load_with_path(mem_file.clone());
        let _ = store
            .add(
                "Rust compiler was updated to 1.97".to_string(),
                kervan_core::engine::memory::MemoryCategory::Decision,
                "deliverable:urn:test:rfc".to_string(),
            )
            .await;
        let _ = store
            .add(
                "User prefers dark mode".to_string(),
                kervan_core::engine::memory::MemoryCategory::Preference,
                "user".to_string(),
            )
            .await;

        let res = cmd_decisions(&[
            "list".into(),
            "--project".into(),
            mem_file.to_str().unwrap().into(),
        ])
        .await;
        assert!(res.is_ok());

        let res_all = cmd_decisions(&[
            "--project".into(),
            mem_file.to_str().unwrap().into(),
            "--category".into(),
            "all".into(),
            "--json".into(),
        ])
        .await;
        assert!(res_all.is_ok());
    }

    #[tokio::test]
    async fn test_cmd_catalog_extract_decisions_dry_run_and_persist() {
        let temp_dir = tempfile::tempdir().unwrap();
        let adr_path = temp_dir.path().join("0001-test-adr.md");
        let adr_content = r#"# 1. ADR Use Event Sourcing

## Context
We need full auditability of deliverables.

## Decision
We will use event-sourcing with SQLite WAL.

## Consequences
All catalog mutations append events.
"#;
        std::fs::write(&adr_path, adr_content).unwrap();

        let res_dry = cmd_catalog(
            "extract-decisions",
            &[adr_path.to_str().unwrap().into(), "--dry-run".into()],
        )
        .await;
        assert!(res_dry.is_ok());

        let mem_file = temp_dir.path().join("memory.jsonl");
        let res_persist = cmd_catalog(
            "extract-decisions",
            &[
                adr_path.to_str().unwrap().into(),
                "--project".into(),
                mem_file.to_str().unwrap().into(),
            ],
        )
        .await;
        assert!(res_persist.is_ok());

        let store = kervan_core::engine::memory::MemoryStore::load_with_path(mem_file);
        let entries = store.list().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].category,
            kervan_core::engine::memory::MemoryCategory::Decision
        );
        assert!(entries[0].content.contains("We will use event-sourcing"));
        // File-variant provenance keys on the path AS GIVEN inside the
        // `local:` namespace (sanitized by IndexEntry::build_urn), so the
        // source ends with the sanitized target path — not the bare file
        // name, which collided across directories.
        let source = &entries[0].source;
        assert!(
            source.starts_with("deliverable:urn:kervan:artifact:local:")
                && source.ends_with("0001-test-adr.md"),
            "unexpected provenance source: {source}"
        );
        assert_ne!(
            source, "deliverable:urn:kervan:artifact:local:0001-test-adr.md",
            "bare file_name keying must not come back"
        );
    }

    #[tokio::test]
    async fn test_unknown_flag_fails_closed_with_accepted_list_on_prune() {
        let res = cmd_catalog("prune", &["--dryrun".into()]).await;
        assert!(
            res.is_err(),
            "typo'd --dryrun must be rejected, not silently ignored"
        );
        let err = res.unwrap_err();
        assert!(
            err.contains("--dryrun"),
            "error must name the offender: {err}"
        );
        assert!(
            err.contains("--dry-run") && err.contains("--older-than") && err.contains("--keep"),
            "error must list the accepted flags: {err}"
        );
    }

    #[tokio::test]
    async fn test_unknown_flag_fails_closed_on_extract_decisions() {
        let res = cmd_catalog(
            "extract-decisions",
            &["--dryrun".into(), "docs/report.md".into()],
        )
        .await;
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(
            err.contains("--dryrun"),
            "error must name the offender: {err}"
        );
        assert!(
            err.contains("--dry-run") && err.contains("--project"),
            "error must list the accepted flags: {err}"
        );
    }

    #[tokio::test]
    async fn test_unknown_flag_fails_closed_on_catalog_list() {
        let res = cmd_catalog("list", &["--frobnicate".into()]).await;
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(
            err.contains("--frobnicate"),
            "error must name the offender: {err}"
        );
        assert!(
            err.contains("--stale-only") && err.contains("--category"),
            "error must list the accepted flags: {err}"
        );
    }

    #[tokio::test]
    async fn test_prune_rejects_non_numeric_keep_value_instead_of_defaulting() {
        let res = cmd_catalog("prune", &["--keep".into(), "abc".into()]).await;
        assert!(
            res.is_err(),
            "--keep abc must not silently become the default of 10"
        );
        let err = res.unwrap_err();
        assert!(
            err.contains("--keep") && err.contains("abc"),
            "error must name both flag and value: {err}"
        );
    }

    #[tokio::test]
    async fn test_list_and_tail_reject_non_numeric_limit_instead_of_defaulting() {
        for sub in ["list", "tail"] {
            let res = cmd_catalog(sub, &["--limit".into(), "abc".into()]).await;
            assert!(
                res.is_err(),
                "--limit abc must not silently become the default of 50 ({sub})"
            );
            let err = res.unwrap_err();
            assert!(
                err.contains("--limit") && err.contains("abc"),
                "error must name both flag and value: {err}"
            );
        }
    }

    #[tokio::test]
    async fn test_extract_decisions_with_two_positionals_is_rejected() {
        let res = cmd_catalog(
            "extract-decisions",
            &["docs/adr/0001.md".into(), "docs/adr/0002.md".into()],
        )
        .await;
        assert!(
            res.is_err(),
            "a second positional must be rejected, not silently ignored"
        );
        let err = res.unwrap_err();
        assert!(
            err.contains("docs/adr/0002.md"),
            "error must name the stray positional: {err}"
        );
    }

    #[tokio::test]
    async fn test_typo_dryrun_flag_is_rejected_and_persists_nothing() {
        let temp_dir = tempfile::tempdir().unwrap();
        let adr_path = temp_dir.path().join("0002-typo-adr.md");
        let adr_content = r#"# 2. ADR Prefer SQLite WAL

## Context
We need concurrency-safe catalog writes.

## Decision
We will adopt SQLite WAL mode for the catalog event log.

## Consequences
Concurrent readers keep working during writes.
"#;
        std::fs::write(&adr_path, adr_content).unwrap();
        let mem_file = temp_dir.path().join("memory.jsonl");

        let res = cmd_catalog(
            "extract-decisions",
            &[
                adr_path.to_str().unwrap().into(),
                "--project".into(),
                mem_file.to_str().unwrap().into(),
                "--dryrun".into(),
            ],
        )
        .await;
        assert!(
            res.is_err(),
            "typo'd --dryrun must fail closed instead of running the real persist"
        );

        let store = kervan_core::engine::memory::MemoryStore::load_with_path(mem_file);
        let entries = store.list().await;
        assert!(
            entries.is_empty(),
            "the destructive persist must NOT have run behind the typo'd flag"
        );
    }

    #[tokio::test]
    async fn test_flag_as_value_is_rejected_and_default_store_stays_untouched() {
        // `extract-decisions doc.md --project --dry-run` used to eat
        // `--dry-run` as the project slug, silently fall back to the DEFAULT
        // memory store, and run a REAL persist with dry-run lost.
        let _env_guard = env_lock().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let prev_home = std::env::var("HOME").ok();
        // `KERVAN_HOME` wins over `HOME` in the state-root resolver: leaving the
        // developer's export in place would point the "default store" assertion
        // at their real one and make it vacuous (#669).
        let prev_kervan_home = std::env::var(brand::env("HOME")).ok();
        std::env::remove_var(brand::env("HOME"));
        std::env::set_var("HOME", temp_dir.path());

        let adr_path = temp_dir.path().join("0003-flag-value-adr.md");
        let adr_content = r#"# 3. ADR Reject Flags As Flag Values

## Context
Value flags used to swallow the following flag silently.

## Decision
A value flag followed by another flag fails closed instead.

## Consequences
Mis-typed invocations surface as errors, not surprise persists.
"#;
        std::fs::write(&adr_path, adr_content).unwrap();

        let res = cmd_catalog(
            "extract-decisions",
            &[
                adr_path.to_str().unwrap().into(),
                "--project".into(),
                "--dry-run".into(),
            ],
        )
        .await;

        if let Some(ref val) = prev_home {
            std::env::set_var("HOME", val);
        } else {
            std::env::remove_var("HOME");
        }
        if let Some(val) = prev_kervan_home {
            std::env::set_var(brand::env("HOME"), val);
        }

        assert!(
            res.is_err(),
            "--project must not consume --dry-run as its value"
        );
        let err = res.unwrap_err();
        assert!(
            err.contains("'--project' requires a value"),
            "error must name the flag and the missing value: {err}"
        );

        // The default store the buggy invocation would have persisted to must
        // stay nonexistent — the real-persist conversion must not happen.
        assert!(
            !temp_dir
                .path()
                .join(".kervan")
                .join("memory.jsonl")
                .exists(),
            "no default memory store may be created behind the mis-typed flag"
        );
    }

    #[tokio::test]
    async fn test_tail_from_rejects_non_numeric_and_flag_values() {
        let res = cmd_catalog("tail", &["--from".into(), "20x".into()]).await;
        assert!(
            res.is_err(),
            "--from 20x must be rejected, not silently tail from the beginning"
        );
        let err = res.unwrap_err();
        assert!(
            err.contains("--from") && err.contains("20x"),
            "error must name both flag and value: {err}"
        );

        let res_flag = cmd_catalog("tail", &["--from".into(), "--follow".into()]).await;
        assert!(
            res_flag.is_err(),
            "--from must not consume --follow as its value"
        );
        assert!(res_flag.unwrap_err().contains("'--from' requires a value"));
    }

    /// Unique local-socket name per call: on Windows the pipe name derives
    /// from the FILE name only (`kervan-<file_name>`), so parallel tests
    /// binding the same file name race on the first pipe instance and fail
    /// with Access Denied.
    fn unique_test_socket_name() -> String {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("run-outcome-{}-{}.sock", std::process::id(), seq)
    }

    /// Event-loop exit-semantics harness: the daemon side of a real local IPC
    /// connection pushes notifications, the client side runs
    /// `run_event_loop` exactly as `run`/`attach` do.
    async fn run_event_loop_with_daemon_events(
        events: Vec<(&'static str, serde_json::Value)>,
    ) -> Result<(), String> {
        use kervan_core::ipc::server::IpcServer;
        use kervan_core::platform::ipc;

        let temp_dir = tempfile::tempdir().unwrap();
        let socket_path = temp_dir.path().join(unique_test_socket_name());
        let server = IpcServer::bind(&socket_path).await.unwrap();
        let peer = ipc::connect(&socket_path).await.unwrap();

        let daemon = tokio::spawn(async move {
            let mut conn = server.accept().await.unwrap();
            for (method, params) in events {
                conn.send_notification(method, params).await.unwrap();
            }
        });

        let mut conn = IpcConnection::from_stream(peer);
        let mut renderer = CockpitRenderer::new();
        let res = run_event_loop(&mut conn, &mut renderer, "").await;
        daemon.await.unwrap();
        res
    }

    #[tokio::test]
    async fn test_run_event_loop_fails_when_team_completes_unsuccessfully() {
        let res = run_event_loop_with_daemon_events(vec![(
            "team/completed",
            serde_json::json!({
                "type": "completed",
                "team_id": "t-fail",
                "success": false,
                "total_tokens": 10,
                "total_cost_usd": 0.01,
            }),
        )])
        .await;
        assert!(
            res.is_err(),
            "a failed Completed event must fail the run command"
        );
        assert!(res.unwrap_err().contains("team execution failed"));
    }

    #[tokio::test]
    async fn test_run_event_loop_succeeds_when_team_completes_successfully() {
        let res = run_event_loop_with_daemon_events(vec![(
            "team/completed",
            serde_json::json!({
                "type": "completed",
                "team_id": "t-ok",
                "success": true,
                "total_tokens": 10,
                "total_cost_usd": 0.01,
            }),
        )])
        .await;
        assert!(
            res.is_ok(),
            "a successful Completed event must keep the run command green: {:?}",
            res
        );
    }

    #[tokio::test]
    async fn test_run_event_loop_fails_when_daemon_disconnects_before_completion() {
        use kervan_core::ipc::server::IpcServer;
        use kervan_core::platform::ipc;

        let temp_dir = tempfile::tempdir().unwrap();
        let socket_path = temp_dir.path().join(unique_test_socket_name());
        let server = IpcServer::bind(&socket_path).await.unwrap();
        let peer = ipc::connect(&socket_path).await.unwrap();

        // The daemon side vanishes without ever emitting a Completed event.
        let daemon_conn = server.accept().await.unwrap();
        drop(daemon_conn);
        drop(server);

        let mut conn = IpcConnection::from_stream(peer);
        let mut renderer = CockpitRenderer::new();
        let res = run_event_loop(&mut conn, &mut renderer, "").await;
        assert!(
            res.is_err(),
            "a connection lost before completion must fail the run command"
        );
        assert!(res.unwrap_err().contains("daemon connection lost"));
    }

    #[tokio::test]
    async fn test_run_event_loop_keeps_running_after_undecodable_event() {
        let res = run_event_loop_with_daemon_events(vec![
            ("team/garbage", serde_json::json!({"not": "a team event"})),
            (
                "team/completed",
                serde_json::json!({
                    "type": "completed",
                    "team_id": "t-recover",
                    "success": true,
                    "total_tokens": 5,
                    "total_cost_usd": 0.0,
                }),
            ),
        ])
        .await;
        assert!(
            res.is_ok(),
            "an undecodable event must warn and continue, not end the run: {:?}",
            res
        );
    }

    #[tokio::test]
    async fn test_fleet_typo_json_flag_is_rejected_with_accepted_list() {
        let temp_dir = tempfile::tempdir().unwrap();
        let reg_file = temp_dir.path().join("projects.json");
        let registry =
            Arc::new(kervan_core::engine::projects::ProjectRegistry::new_with_path(reg_file));

        let res = cmd_catalog_fleet_in(&["--jsn".into()], Some(registry)).await;
        assert!(
            res.is_err(),
            "a typo'd --jsn must not silently fall back to text mode"
        );
        let err = res.unwrap_err();
        assert!(
            err.contains("--jsn") && err.contains("--json"),
            "error must name the offender and the accepted flag: {err}"
        );
    }

    #[tokio::test]
    async fn test_catalog_status_rejects_extra_positionals() {
        let res = cmd_catalog(
            "status",
            &["docs/report.html".into(), "docs/other.html".into()],
        )
        .await;
        assert!(
            res.is_err(),
            "a second positional must be rejected, not silently ignored"
        );
        let err = res.unwrap_err();
        assert!(
            err.contains("docs/other.html"),
            "error must name the stray positional: {err}"
        );
    }

    #[test]
    fn test_render_fleet_result_poisoned_payload_is_ok_in_text_mode() {
        // Schema-skewed payload: the live-daemon path must not fail or render
        // as an empty success — it warns on stderr and prints the raw JSON.
        let val = serde_json::json!({ "unexpected_schema": true, "nodes": 42 });
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        render_fleet_result_into(&mut out, &mut err, val.clone(), false).unwrap();
        let out = String::from_utf8(out).unwrap();
        let err = String::from_utf8(err).unwrap();
        assert!(
            out.contains("\"unexpected_schema\": true"),
            "raw JSON must survive the skew: {out}"
        );
        assert!(
            err.contains("schema does not match"),
            "stderr must explain the skew: {err}"
        );
        assert!(
            !out.trim().is_empty(),
            "stdout must not be an empty success"
        );
    }

    #[test]
    fn test_render_fleet_result_json_mode_passes_payload_through() {
        let val = serde_json::json!({ "unexpected_schema": true });
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        render_fleet_result_into(&mut out, &mut err, val, true).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.contains("\"unexpected_schema\": true"),
            "json mode passes the raw payload through verbatim: {out}"
        );
        assert!(
            String::from_utf8(err).unwrap().is_empty(),
            "json mode must not warn"
        );
    }

    #[test]
    fn test_render_fleet_result_valid_report_renders() {
        let report = kervan_core::engine::catalog::FederatedCatalog::new(std::sync::Arc::new(
            kervan_core::engine::projects::ProjectRegistry::new(),
        ));
        // An empty registry still produces a deserializable FleetStatusReport;
        // exercise the happy path through the same helper the CLI uses.
        let val = serde_json::to_value(
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(async { report.fleet_status().await.unwrap() }),
        )
        .unwrap();
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        render_fleet_result_into(&mut out, &mut err, val, false).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(
            !out.trim().is_empty(),
            "a valid report renders its text table: {out}"
        );
        assert!(
            String::from_utf8(err).unwrap().is_empty(),
            "a valid report must not warn"
        );
    }

    /// Write sink that always fails like a consumer-closed pipe (`| head`).
    struct BrokenPipe;
    impl std::io::Write for BrokenPipe {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn test_write_report_into_text_renders_table() {
        let report = kervan_core::engine::catalog::FederatedCatalog::new(std::sync::Arc::new(
            kervan_core::engine::projects::ProjectRegistry::new(),
        ));
        let val = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async { report.fleet_status().await.unwrap() });
        let mut out: Vec<u8> = Vec::new();
        write_report_into(&mut out, &val, false).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.contains("Kervan Fleet Catalog Status"),
            "text mode renders the report table: {out}"
        );
    }

    #[test]
    fn test_write_report_into_json_renders_pretty() {
        let report = kervan_core::engine::catalog::FederatedCatalog::new(std::sync::Arc::new(
            kervan_core::engine::projects::ProjectRegistry::new(),
        ));
        let val = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async { report.fleet_status().await.unwrap() });
        let mut out: Vec<u8> = Vec::new();
        write_report_into(&mut out, &val, true).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.contains("\"total_projects\""),
            "json mode renders pretty JSON of the report: {out}"
        );
    }

    #[test]
    fn test_write_report_into_broken_pipe_fails_with_named_stream() {
        let report = kervan_core::engine::catalog::FederatedCatalog::new(std::sync::Arc::new(
            kervan_core::engine::projects::ProjectRegistry::new(),
        ));
        let val = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async { report.fleet_status().await.unwrap() });
        let mut out = BrokenPipe;
        let err = write_report_into(&mut out, &val, false).unwrap_err();
        assert!(
            err.contains("Failed to write fleet status table to stdout"),
            "error must name the stream and artifact: {err}"
        );
        assert!(
            err.contains("broken pipe"),
            "error must carry the io error kind: {err}"
        );
    }

    #[test]
    fn test_prune_summary_line_error_count_never_wears_success_glyph() {
        // The error summary prints before the command returns Err; it must not
        // celebrate with the ✨ glyph or hide the deletion/error split.
        let line = prune_summary_line(12, 3);
        assert!(line.contains('⚠'), "error summary must warn: {line}");
        assert!(
            !line.contains('✨'),
            "error summary must not celebrate: {line}"
        );
        assert!(line.contains("deleted: 12"), "must keep the count: {line}");
        assert!(
            line.contains("3 error(s)"),
            "must keep the error count: {line}"
        );

        let clean = prune_summary_line(7, 0);
        assert!(clean.contains('✨'), "clean run keeps its glyph: {clean}");
        assert!(
            !clean.contains("error"),
            "clean run mentions no errors: {clean}"
        );
    }
}

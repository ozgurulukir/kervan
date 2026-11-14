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

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use kervan_core::brand;
use kervan_core::engine::team::events::TeamEvent;
use kervan_core::engine::team::scheduler::DagScheduler;
use kervan_core::engine::team::types::{AgentTeam, TeamMode};
use kervan_core::ipc::protocol::{JsonRpcMessage, RequestId};
use kervan_core::ipc::server::IpcConnection;

// ── DAG Registry Types ─────────────────────────────────────────

#[derive(serde::Deserialize, Clone, Debug)]
struct DagRegistryEntry {
    intent: String,
    dag_file: String,
    display_name: String,
    description: String,
    trigger_phrases: Vec<String>,
    keywords: Vec<String>,
    expected_duration: String,
    estimated_cost: String,
}

/// Match result with confidence score
struct MatchResult {
    entry: DagRegistryEntry,
    score: f64,
    matched_phrases: Vec<String>,
}

fn load_registry() -> Result<Vec<DagRegistryEntry>, String> {
    let mut candidates = Vec::new();
    if let Ok(kervan_home) = std::env::var("KERVAN_HOME") {
        candidates.push(format!("{}/fixtures/dag_registry.json", kervan_home));
        candidates.push(format!("{}/templates/dag_registry.json", kervan_home));
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        candidates.push(format!("{}/.kervan/fixtures/dag_registry.json", home));
        candidates.push(format!("{}/.kervan/templates/dag_registry.json", home));
    }
    candidates.push(".kervan/fixtures/dag_registry.json".to_string());
    candidates.push("tests/fixtures/dag_registry.json".to_string());
    candidates.push("kervan-core/tests/fixtures/dag_registry.json".to_string());

    let content = candidates
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .ok_or_else(|| {
            format!(
                "Cannot find dag_registry.json. To fix, ensure Kervan fixtures are installed in ~/.kervan/fixtures/ (searched: {:?})",
                candidates
            )
        })?;
    let entries: Vec<DagRegistryEntry> =
        serde_json::from_str(&content).map_err(|e| format!("Invalid registry: {}", e))?;
    Ok(entries)
}

/// Match natural language input against the DAG registry.
fn match_intent(input: &str, registry: &[DagRegistryEntry]) -> Vec<MatchResult> {
    let input_lower = input.to_lowercase();
    let mut results: Vec<MatchResult> = Vec::new();

    for entry in registry {
        let mut score = 0.0_f64;
        let mut matched_phrases: Vec<String> = Vec::new();

        for phrase in &entry.trigger_phrases {
            if input_lower.contains(&phrase.to_lowercase()) {
                score += 3.0;
                matched_phrases.push(phrase.clone());
            }
        }

        for kw in &entry.keywords {
            if input_lower.contains(&kw.to_lowercase()) {
                score += 1.0;
                matched_phrases.push(kw.clone());
            }
        }

        let desc_lower = entry.description.to_lowercase();
        for word in input_lower.split_whitespace() {
            if word.len() >= 2 && desc_lower.contains(word) {
                score += 0.5;
            }
        }

        if score > 0.0 {
            results.push(MatchResult {
                entry: entry.clone(),
                score,
                matched_phrases,
            });
        }
    }

    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    results
}

fn resolve_dag_path(dag_file: &str) -> Result<String, String> {
    let mut candidates = vec![
        dag_file.to_string(),
        format!(".kervan/fixtures/{}", dag_file),
    ];
    if let Ok(kervan_home) = std::env::var("KERVAN_HOME") {
        candidates.push(format!("{}/fixtures/{}", kervan_home, dag_file));
        candidates.push(format!("{}/templates/{}", kervan_home, dag_file));
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        candidates.push(format!("{}/.kervan/fixtures/{}", home, dag_file));
        candidates.push(format!("{}/.kervan/templates/{}", home, dag_file));
    }
    // Development repository fallbacks
    candidates.push(format!("tests/fixtures/{}", dag_file));
    candidates.push(format!("kervan-core/tests/fixtures/{}", dag_file));

    for p in &candidates {
        if Path::new(p).exists() {
            return Ok(p.clone());
        }
    }
    Err(format!(
        "Cannot find DAG file '{}'. To fix, provide a valid path or install to ~/.kervan/fixtures/ (searched: {:?})",
        dag_file, candidates
    ))
}

fn load_dag(path: &str) -> Result<AgentTeam, String> {
    let content =
        std::fs::read_to_string(path).map_err(|e| format!("Cannot read '{}': {}", path, e))?;
    let team: AgentTeam =
        serde_json::from_str(&content).map_err(|e| format!("Invalid DAG JSON: {}", e))?;
    if team.mode != TeamMode::Dag {
        return Err(format!(
            "Expected mode 'dag', got '{}'. This DAG loader only supports DAG mode.",
            team.mode
        ));
    }
    Ok(team)
}

// ── Socket Resolution & Daemon Connection ──────────────────────

/// Resolve the fixed daemon socket path — the same single platform
/// resolution the daemon uses: preferred fixed location when available,
/// otherwise the temp-dir fixed name (historical client behavior).
pub fn resolve_daemon_socket() -> Option<PathBuf> {
    use kervan_core::platform::paths;
    Some(
        paths::fixed_socket_path(brand::SOCKET_NAME)
            .unwrap_or_else(|| paths::socket_path(brand::SOCKET_NAME)),
    )
}

/// Connect to the running Kervan daemon at a specific socket path.
async fn connect_to_daemon_at(socket_path: &Path) -> Result<IpcConnection, String> {
    use kervan_core::platform::ipc;

    if !socket_path.exists() {
        return Err(format!(
            "Daemon socket not found at {}",
            socket_path.display()
        ));
    }

    let stream = ipc::connect(socket_path).await.map_err(|e| {
        format!(
            "Failed to connect to socket {}: {}",
            socket_path.display(),
            e
        )
    })?;

    let mut conn = IpcConnection::from_stream(stream);

    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".".to_string());

    let init_params = serde_json::json!({
        "cwd": cwd,
        "settings": {},
        "protocol_version": "1",
        "shared_session_id": "kervan-team-cockpit"
    });

    conn.send_request("initialize", init_params, RequestId::Number(1))
        .await
        .map_err(|e| format!("Failed to send initialize request: {}", e))?;

    let init_resp = conn
        .recv_message()
        .await
        .map_err(|e| format!("Failed to receive initialize response: {}", e))?;

    match init_resp {
        JsonRpcMessage::Response(_) => Ok(conn),
        JsonRpcMessage::ErrorResponse(err) => Err(format!(
            "Daemon initialization rejected: {}",
            err.error.message
        )),
        _ => Err("Unexpected response from daemon during handshake".to_string()),
    }
}

/// Connect to the running Kervan daemon and complete initialization handshake.
async fn connect_to_daemon() -> Result<IpcConnection, String> {
    let socket_path = resolve_daemon_socket()
        .ok_or_else(|| "Could not resolve daemon socket path".to_string())?;
    connect_to_daemon_at(&socket_path).await
}

// ── Live Stream Cockpit Renderer ───────────────────────────────

const SPINNERS: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Default)]
pub struct CockpitRenderer {
    pub team_id: Option<String>,
    spinner_idx: usize,
}

impl CockpitRenderer {
    pub fn new() -> Self {
        Self {
            team_id: None,
            spinner_idx: 0,
        }
    }

    pub fn next_spinner(&mut self) -> &'static str {
        let s = SPINNERS[self.spinner_idx % SPINNERS.len()];
        self.spinner_idx = (self.spinner_idx + 1) % SPINNERS.len();
        s
    }

    pub fn render_event(&mut self, event: &TeamEvent) {
        match event {
            TeamEvent::Started {
                team_id,
                mode,
                agent_count,
                wave_count,
            } => {
                self.team_id = Some(team_id.clone());
                println!("╔══════════════════════════════════════════════════════════════╗");
                println!("║  🚀 Kervan Team Cockpit: {} ({})", team_id, mode);
                println!("║  Agents: {} | Total Waves: {}", agent_count, wave_count);
                println!("╚══════════════════════════════════════════════════════════════╝\n");
            }
            TeamEvent::WaveStarted {
                wave_index,
                agent_ids,
                ..
            } => {
                let spin = self.next_spinner();
                println!(
                    "🌊 Wave {} started {} [{}]",
                    wave_index,
                    spin,
                    agent_ids.join(", ")
                );
            }
            TeamEvent::AgentProgress {
                agent_id,
                status,
                current_tool,
                turns,
                ..
            } => {
                let spin = self.next_spinner();
                let tool_str = current_tool
                    .as_deref()
                    .map(|t| format!(" | tool: {}", t))
                    .unwrap_or_default();
                println!(
                    "  ├─ [{}] {} {} (turn {}{})",
                    agent_id, spin, status, turns, tool_str
                );
            }
            TeamEvent::AgentCompleted {
                agent_id,
                success,
                tokens,
                duration_ms,
                ..
            } => {
                let badge = if *success { "✅ Done" } else { "❌ Failed" };
                println!(
                    "  ├─ [{}] {} ({} tokens, {}ms)",
                    agent_id, badge, tokens, duration_ms
                );
            }
            TeamEvent::WavePaused {
                wave_index, prompt, ..
            } => {
                println!("\n⏸️  Wave {} completed. Paused for review.", wave_index);
                if let Some(p) = prompt {
                    println!("   Review prompt: {}", p);
                }
            }
            TeamEvent::WaveCompleted {
                wave_index,
                duration_ms,
                ..
            } => {
                println!("🏁 Wave {} finished ({}ms)\n", wave_index, duration_ms);
            }
            TeamEvent::ArtifactSaved {
                agent_id,
                path,
                bytes,
                ..
            } => {
                println!(
                    "  └─ 📦 Artifact saved [{}]: {} ({} bytes)",
                    agent_id, path, bytes
                );
            }
            TeamEvent::ArtifactConflict {
                agent_id,
                path,
                expected_version,
                actual_version,
                policy,
                ..
            } => {
                println!(
                    "  └─ ⚠️  Artifact conflict [{}]: {} (policy: {}, expected: {:?}, actual: {:?})",
                    agent_id, path, policy, expected_version, actual_version
                );
            }
            TeamEvent::Error {
                agent_id, error, ..
            } => {
                let who = agent_id.as_deref().unwrap_or("team");
                println!("  └─ ❌ Error [{}]: {}", who, error);
            }
            TeamEvent::Completed {
                success,
                total_tokens,
                total_cost_usd,
                summary,
                ..
            } => {
                let badge = if *success {
                    "✅ Succeeded"
                } else {
                    "❌ Failed"
                };
                println!("\n══════════════════════════════════════════════════════════════");
                println!("🎉 Team Execution: {}", badge);
                println!("   Total Tokens:  {}", total_tokens);
                println!("   Total Cost:    ${:.4}", total_cost_usd);
                if let Some(sum) = summary {
                    println!("   Summary:       {}", sum);
                }
                println!("══════════════════════════════════════════════════════════════\n");
            }
        }
    }

    pub fn render_summary(&self, success: bool, tokens: u64, cost: f64, duration_ms: u64) {
        let badge = if success {
            "✅ Succeeded"
        } else {
            "❌ Failed"
        };
        println!("\n══════════════════════════════════════════════════════════════");
        println!("🎉 Team Execution: {} ({}ms)", badge, duration_ms);
        println!("   Total Tokens:  {}", tokens);
        println!("   Total Cost:    ${:.4}", cost);
        println!("══════════════════════════════════════════════════════════════\n");
    }
}

// ── Interactive Checkpoint Handling ────────────────────────────

async fn read_user_line() -> Result<String, String> {
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map(|_| line)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn handle_checkpoint(
    conn: &mut IpcConnection,
    team_id: &str,
    params: &serde_json::Value,
) -> Result<(), String> {
    let intermediate = params
        .get("intermediate_state")
        .cloned()
        .unwrap_or(serde_json::Value::Null);

    loop {
        println!("\n[C] Continue | [I] Inspect agent outputs | [S] Inject SharedState | [A] Abort");
        print!("Choice > ");
        std::io::stdout().flush().map_err(|e| e.to_string())?;

        let line = read_user_line().await?;
        let choice = line.trim().to_uppercase();

        match choice.as_str() {
            "C" | "" => {
                println!("▶️  Resuming execution...");
                let resume_params = serde_json::json!({
                    "team_id": team_id
                });
                conn.send_request("teamResume", resume_params, RequestId::Number(100))
                    .await
                    .map_err(|e| format!("Failed to send teamResume: {}", e))?;
                break;
            }
            "I" => {
                println!("\n🔍 --- Intermediate State & Outputs ---");
                if let Ok(pretty) = serde_json::to_string_pretty(&intermediate) {
                    println!("{}", pretty);
                } else {
                    println!("{:?}", intermediate);
                }
                println!("---------------------------------------");
            }
            "S" => {
                print!("State JSON (e.g. {{\"key\": \"val\"}}) > ");
                std::io::stdout().flush().map_err(|e| e.to_string())?;
                let state_line = read_user_line().await?;
                let trimmed = state_line.trim();
                match serde_json::from_str::<HashMap<String, serde_json::Value>>(trimmed) {
                    Ok(state_map) => {
                        let inject_params = serde_json::json!({
                            "team_id": team_id,
                            "injected_state": state_map
                        });
                        conn.send_request("teamResume", inject_params, RequestId::Number(101))
                            .await
                            .map_err(|e| format!("Failed to inject state and resume: {}", e))?;
                        println!("💉 State injected. Resuming...");
                        break;
                    }
                    Err(e) => {
                        println!("❌ Invalid JSON: {}. Please try again.", e);
                    }
                }
            }
            "A" => {
                println!("🛑 Aborting team execution...");
                let abort_params = serde_json::json!({
                    "team_id": team_id
                });
                conn.send_request("teamAbort", abort_params, RequestId::Number(102))
                    .await
                    .map_err(|e| format!("Failed to send teamAbort: {}", e))?;
                println!("Team execution aborted.");
                break;
            }
            other => {
                println!(
                    "Unrecognized choice '{}'. Please enter C, I, S, or A.",
                    other
                );
            }
        }
    }
    Ok(())
}

async fn run_event_loop(
    conn: &mut IpcConnection,
    renderer: &mut CockpitRenderer,
    fallback_team_id: &str,
) -> Result<(), String> {
    // Outcome tracking: a failed team execution or a daemon connection lost
    // before completion used to break out and return Ok(()), so `run` exited 0
    // and printed "✨ Done." over a failed execution.
    let mut completed_success: Option<bool> = None;
    loop {
        let msg = match conn.recv_message().await {
            Ok(m) => m,
            Err(_) => {
                break;
            }
        };

        match msg {
            JsonRpcMessage::Notification(notif) => {
                let event = match serde_json::from_value::<TeamEvent>(notif.params.clone()) {
                    Ok(event) => event,
                    Err(e) => {
                        eprintln!(
                            "warning: undecodable team event on '{}': {}",
                            notif.method, e
                        );
                        continue;
                    }
                };
                let team_id = match &event {
                    TeamEvent::Started { team_id, .. } => team_id.clone(),
                    TeamEvent::WaveStarted { team_id, .. } => team_id.clone(),
                    TeamEvent::AgentProgress { team_id, .. } => team_id.clone(),
                    TeamEvent::AgentCompleted { team_id, .. } => team_id.clone(),
                    TeamEvent::WavePaused { team_id, .. } => team_id.clone(),
                    TeamEvent::WaveCompleted { team_id, .. } => team_id.clone(),
                    TeamEvent::Completed { team_id, .. } => team_id.clone(),
                    TeamEvent::ArtifactSaved { team_id, .. } => team_id.clone(),
                    TeamEvent::ArtifactConflict { team_id, .. } => team_id.clone(),
                    TeamEvent::Error { team_id, .. } => team_id.clone(),
                };
                if renderer.team_id.is_none() && !team_id.is_empty() {
                    renderer.team_id = Some(team_id.clone());
                }

                let is_paused = matches!(event, TeamEvent::WavePaused { .. });
                let is_completed = matches!(event, TeamEvent::Completed { .. });

                renderer.render_event(&event);

                if is_paused {
                    let active_id = renderer.team_id.as_deref().unwrap_or(fallback_team_id);
                    handle_checkpoint(conn, active_id, &notif.params).await?;
                }

                if is_completed {
                    completed_success =
                        Some(matches!(event, TeamEvent::Completed { success: true, .. }));
                    break;
                }
            }
            JsonRpcMessage::Response(resp) => {
                if let Some(success) = resp.result.get("success") {
                    let is_success = success.as_bool().unwrap_or(false);
                    let duration = resp
                        .result
                        .get("duration_ms")
                        .and_then(|d| d.as_u64())
                        .unwrap_or(0);
                    let tokens = resp
                        .result
                        .get("total_tokens")
                        .and_then(|t| t.as_u64())
                        .unwrap_or(0);
                    let cost = resp
                        .result
                        .get("total_cost_usd")
                        .and_then(|c| c.as_f64())
                        .unwrap_or(0.0);
                    renderer.render_summary(is_success, tokens, cost, duration);
                    completed_success = Some(is_success);
                    break;
                }
            }
            JsonRpcMessage::ErrorResponse(err) => {
                eprintln!("\n❌ RPC Error [{}]: {}", err.error.code, err.error.message);
                return Err(err.error.message);
            }
            _ => {}
        }
    }
    match completed_success {
        Some(true) => Ok(()),
        Some(false) => Err("team execution failed".to_string()),
        None => Err("daemon connection lost before team completion".to_string()),
    }
}

// ── Commands ───────────────────────────────────────────────────

fn cmd_match(input: &str) -> Result<(), String> {
    let registry = load_registry()?;
    let results = match_intent(input, &registry);

    if results.is_empty() {
        println!("🤔 No matching DAG workflow found for: \"{}\"", input);
        println!();
        println!("Available workflows:");
        for entry in &registry {
            println!("  • {} ({})", entry.display_name, entry.intent);
        }
        return Ok(());
    }

    let best = &results[0];
    let confidence_pct = if best.score >= 6.0 {
        "high"
    } else if best.score >= 3.0 {
        "medium"
    } else {
        "low"
    };

    println!("╔══════════════════════════════════════════════╗");
    println!(
        "║  🔍 Intent: {} (confidence: {})",
        best.entry.intent, confidence_pct
    );
    println!("╠══════════════════════════════════════════════╣");
    println!("║  {}", best.entry.display_name);
    println!("║  {}", best.entry.description);
    println!(
        "║  Duration: {} | Cost: {}",
        best.entry.expected_duration, best.entry.estimated_cost
    );
    println!("║  Matched: {}", best.matched_phrases.join(", "));
    println!("╚══════════════════════════════════════════════╝");
    println!();

    if results.len() > 1 && results[1].score >= best.score * 0.5 {
        println!("Other possibilities:");
        for r in &results[1..results.len().min(3)] {
            if r.score >= 1.0 {
                println!("  · {} (score: {:.1})", r.entry.display_name, r.score);
            }
        }
        println!();
    }

    let dag_path = resolve_dag_path(&best.entry.dag_file)?;
    let team = load_dag(&dag_path)?;
    let mut scheduler =
        DagScheduler::from_team(&team).map_err(|e| format!("Scheduler error: {}", e))?;
    scheduler
        .build()
        .map_err(|e| format!("Invalid DAG: {}", e))?;

    let waves = scheduler.execution_waves().map_err(|e| e.to_string())?;
    println!(
        "✅ DAG valid: {} agents, {} waves",
        team.agents.len(),
        waves.len()
    );
    for (i, wave) in waves.iter().enumerate() {
        println!("   Wave {}: {}", i, wave.nodes.join(" → "));
    }

    let critical = scheduler.critical_path().map_err(|e| e.to_string())?;
    println!("   Critical: {}", critical.join(" → "));

    println!();
    println!("📋 To execute:");
    println!("   kervan-team validate {}", dag_path);
    println!("   kervan-team run {}", dag_path);

    Ok(())
}

fn cmd_repl() -> Result<(), String> {
    let registry = load_registry()?;

    println!("╔══════════════════════════════════════════════╗");
    println!("║  🤖 Kervan Multi-Agent Team REPL            ║");
    println!("╠══════════════════════════════════════════════╣");
    println!("║  Describe what you want in natural language. ║");
    println!("║  Type /help, /list, or /quit.                ║");
    println!("╚══════════════════════════════════════════════╝");
    println!();

    let stdin = std::io::stdin();
    let mut line = String::new();

    loop {
        line.clear();
        print!("kervan> ");
        std::io::stdout().flush().unwrap();

        match stdin.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                eprintln!("Read error: {}", e);
                break;
            }
        }

        let input = line.trim();

        if input.is_empty() {
            continue;
        }

        match input {
            "/quit" | "/exit" | "/q" => {
                println!("Bye!");
                break;
            }
            "/help" | "/h" => {
                println!("Commands:");
                println!("  /help, /h     — this message");
                println!("  /list, /l     — list available DAG workflows");
                println!("  /quit, /q     — exit");
                println!("  anything else  — match against DAG registry");
                println!();
                continue;
            }
            "/list" | "/l" => {
                println!("Available DAG workflows:");
                for entry in &registry {
                    println!("  {} — {}", entry.display_name, entry.description);
                }
                println!();
                continue;
            }
            _ => match cmd_match(input) {
                Ok(()) => println!(),
                Err(e) => eprintln!("Error: {}\n", e),
            },
        }
    }

    Ok(())
}

fn cmd_validate(dag_path: &str) -> Result<(), String> {
    let resolved_path = if Path::new(dag_path).exists() {
        dag_path.to_string()
    } else {
        resolve_dag_path(dag_path)?
    };
    let team = load_dag(&resolved_path)?;
    let dag_name = team.name.as_deref().unwrap_or(&team.id);

    println!("═══ DAG: {} ═══", dag_name);
    println!("Task: {}", team.task);
    println!("  Agents: {}", team.agents.len());
    if let Some(b) = &team.budget {
        println!(
            "  Budget: ${:.2} | {} tokens | {}s timeout",
            b.max_cost_usd.unwrap_or(f64::INFINITY),
            b.max_tokens.unwrap_or(u64::MAX),
            b.max_time_secs.unwrap_or(0),
        );
    }

    let mut scheduler =
        DagScheduler::from_team(&team).map_err(|e| format!("Scheduler error: {}", e))?;
    scheduler
        .build()
        .map_err(|e| format!("Invalid DAG: {}", e))?;

    println!("✅ DAG structure valid — no cycles, all dependencies satisfied.");

    let sorted = scheduler.topological_sort().map_err(|e| e.to_string())?;
    println!("\n📋 Execution order (topological):");
    for (i, id) in sorted.iter().enumerate() {
        let agent = team
            .get_agent(id)
            .ok_or_else(|| format!("Agent '{}' not found in team", id))?;
        let dep_str = if agent.dependencies.is_empty() {
            "(root)".to_string()
        } else {
            format!("← {}", agent.dependencies.join(", "))
        };
        println!("  {}. {} {}", i + 1, id, dep_str);
    }

    let waves = scheduler.execution_waves().map_err(|e| e.to_string())?;
    println!("\n🌊 Execution waves:");
    for wave in &waves {
        let label = if wave.parallel {
            "parallel"
        } else {
            "sequential"
        };
        println!(
            "  Wave {} ({}): {}",
            wave.wave,
            label,
            wave.nodes.join(", ")
        );
    }

    let critical = scheduler.critical_path().map_err(|e| e.to_string())?;
    println!("\n🔴 Critical path: {}", critical.join(" → "));
    println!();

    for agent in &team.agents {
        let deps = if agent.dependencies.is_empty() {
            "none".to_string()
        } else {
            agent.dependencies.join(", ")
        };
        let preview: String = agent.prompt.chars().take(80).collect();
        println!("  [{}] ← {} | {}...", agent.id, deps, preview);
    }

    Ok(())
}

fn cmd_dot(dag_path: &str) -> Result<(), String> {
    let resolved_path = if Path::new(dag_path).exists() {
        dag_path.to_string()
    } else {
        resolve_dag_path(dag_path)?
    };
    let team = load_dag(&resolved_path)?;
    let mut scheduler =
        DagScheduler::from_team(&team).map_err(|e| format!("Scheduler error: {}", e))?;
    scheduler
        .build()
        .map_err(|e| format!("Invalid DAG: {}", e))?;
    // `| dot -Tpng` is documented usage; DOT graphs exceed the pipe buffer,
    // so graphviz exiting early must fail loudly instead of panicking here.
    writeln!(std::io::stdout(), "{}", scheduler.to_dot())
        .map_err(|e| format!("Failed to write DOT graph to stdout: {}", e))?;
    Ok(())
}

async fn cmd_run(
    target: &str,
    step_by_step: bool,
    output_path: Option<&str>,
    if_stale: bool,
) -> Result<(), String> {
    cmd_run_in(target, step_by_step, output_path, if_stale, None).await
}

async fn cmd_run_in(
    target: &str,
    step_by_step: bool,
    output_path: Option<&str>,
    if_stale: bool,
    catalog_path_override: Option<&Path>,
) -> Result<(), String> {
    let (mut team_opt, is_file) = if Path::new(target).exists() {
        let team = load_dag(target)?;
        (Some(team), true)
    } else if let Ok(path) = resolve_dag_path(target) {
        let team = load_dag(&path)?;
        (Some(team), true)
    } else {
        (None, false)
    };

    if let Some(out_p) = output_path {
        if let Some(ref mut team) = team_opt {
            let is_dir = out_p.ends_with('/') || out_p.ends_with('\\') || Path::new(out_p).is_dir();
            if is_dir {
                let out_dir = out_p.trim_end_matches('/').trim_end_matches('\\');
                for agent in &mut team.agents {
                    let ext = agent
                        .output_file
                        .as_ref()
                        .and_then(|p| Path::new(p).extension().and_then(|e| e.to_str()))
                        .unwrap_or_else(|| {
                            if agent.prompt.to_lowercase().contains("html") {
                                "html"
                            } else {
                                "md"
                            }
                        });
                    agent.output_file = Some(format!("{}/{}.{}", out_dir, agent.id, ext));
                }
            } else {
                let non_leaves: std::collections::HashSet<&str> = team
                    .agents
                    .iter()
                    .flat_map(|a| a.dependencies.iter().map(|s| s.as_str()))
                    .collect();
                let leaf_ids: Vec<String> = team
                    .agents
                    .iter()
                    .filter(|a| !non_leaves.contains(a.id.as_str()))
                    .map(|a| a.id.clone())
                    .collect();

                let target_agent_id = leaf_ids
                    .last()
                    .cloned()
                    .or_else(|| team.agents.last().map(|a| a.id.clone()));
                if let Some(id) = target_agent_id {
                    if let Some(agent) = team.get_agent_mut(&id) {
                        agent.output_file = Some(out_p.to_string());
                    }
                }
            }
        }
    }

    if if_stale {
        if let Some(ref team) = team_opt {
            let fresh_paths = detect_fresh_skip(team, catalog_path_override).await;
            if !fresh_paths.is_empty() {
                println!("⚡ Deliverable is fresh. Skipping execution.");
                for p in &fresh_paths {
                    println!("   Cached deliverable: {}", p);
                }
                return Ok(());
            }
        }
    }

    let socket_path = resolve_daemon_socket();
    let conn_res = match socket_path {
        Some(ref p) => connect_to_daemon_at(p).await,
        None => Err("No daemon socket found".to_string()),
    };

    match conn_res {
        Ok(mut conn) => {
            println!("⚡ Connected to Kervan daemon. Launching team execution...\n");

            let (mode, task, count, team_payload) = if let Some(ref team) = team_opt {
                (
                    "dag".to_string(),
                    team.task.clone(),
                    None,
                    Some(serde_json::to_value(team).map_err(|e| e.to_string())?),
                )
            } else {
                ("parallel".to_string(), target.to_string(), Some(2), None)
            };

            let spawn_params = serde_json::json!({
                "mode": mode,
                "task": task,
                "count": count,
                "step_by_step": step_by_step,
                "team": team_payload,
            });

            conn.send_request("teamSpawnAndRun", spawn_params, RequestId::Number(10))
                .await
                .map_err(|e| format!("Failed to send teamSpawnAndRun: {}", e))?;

            let mut renderer = CockpitRenderer::new();
            run_event_loop(&mut conn, &mut renderer, "").await
        }
        Err(err) => {
            println!("⚠️  Daemon is not running ({}).", err);
            println!("    Falling back to offline DAG validation:\n");

            if is_file {
                let path = if Path::new(target).exists() {
                    target.to_string()
                } else {
                    resolve_dag_path(target)?
                };
                cmd_validate(&path)
            } else {
                cmd_match(target)
            }
        }
    }
}

/// `--if-stale` decision seam: every leaf agent's output_file must be
/// reported fresh by the catalog for execution to be skippable. Returns the
/// fresh deliverable paths (the agents' output_file strings); an empty
/// vector means "not skippable — run the team". Extracted verbatim from
/// `cmd_run_in` so tests can pin the fresh/skip verdict without capturing
/// stdout.
async fn detect_fresh_skip(team: &AgentTeam, catalog_path_override: Option<&Path>) -> Vec<String> {
    let non_leaves: std::collections::HashSet<&str> = team
        .agents
        .iter()
        .flat_map(|a| a.dependencies.iter().map(|s| s.as_str()))
        .collect();
    let leaf_agents: Vec<&kervan_core::engine::team::types::SubAgent> = team
        .agents
        .iter()
        .filter(|a| !non_leaves.contains(a.id.as_str()))
        .collect();

    let mut all_fresh = true;
    let mut fresh_paths = Vec::new();

    for leaf in &leaf_agents {
        if let Some(ref out_p) = leaf.output_file {
            if let Some(status_val) = check_artifact_freshness(out_p, catalog_path_override).await {
                let is_fresh = status_val
                    .get("status")
                    .or_else(|| status_val.get("type"))
                    .and_then(|v| v.as_str())
                    == Some("fresh");
                if is_fresh {
                    fresh_paths.push(out_p.clone());
                    continue;
                }
            }
            all_fresh = false;
            break;
        } else {
            all_fresh = false;
            break;
        }
    }

    if !leaf_agents.is_empty() && all_fresh && !fresh_paths.is_empty() {
        fresh_paths
    } else {
        Vec::new()
    }
}

async fn cmd_attach(team_id: &str) -> Result<(), String> {
    let mut conn = connect_to_daemon().await?;

    println!("🔗 Attaching to active team: {}\n", team_id);

    let sub_params = serde_json::json!({ "team_id": team_id });
    conn.send_request("teamSubscribe", sub_params, RequestId::Number(2))
        .await
        .map_err(|e| format!("Failed to subscribe to team: {}", e))?;

    let status_params = serde_json::json!({ "team_id": team_id });
    conn.send_request("teamStatus", status_params, RequestId::Number(3))
        .await
        .map_err(|e| format!("Failed to request status: {}", e))?;

    let mut renderer = CockpitRenderer::new();
    renderer.team_id = Some(team_id.to_string());

    run_event_loop(&mut conn, &mut renderer, team_id).await
}

// ── Catalog Subcommands ───────────────────────────────────────

async fn cmd_catalog(subcmd: &str, args: &[String]) -> Result<(), String> {
    match subcmd {
        "list" => cmd_catalog_list(args).await,
        "inspect" | "get" => cmd_catalog_inspect(args).await,
        "history" => cmd_catalog_history(args).await,
        "why" => cmd_catalog_why(args).await,
        "explore" => cmd_catalog_explore(args).await,
        "status" | "freshness" => {
            if args.is_empty() {
                return Err("Usage: kervan-team catalog status <urn_or_path>".to_string());
            }
            if args.len() > 1 {
                return Err(unknown_flag_err(&args[1], &["<urn_or_path>"]));
            }
            cmd_catalog_status(&args[0]).await
        }
        "sync" => cmd_catalog_sync(args).await,
        "prune" => cmd_catalog_prune(args).await,
        "tail" => cmd_catalog_tail(args).await,
        "fleet" => cmd_catalog_fleet(args).await,
        "extract-decisions" => cmd_catalog_extract_decisions(args).await,
        "decisions" => cmd_decisions(args).await,
        _ => Err(format!(
            "Unknown catalog subcommand: '{}'. Valid subcommands: list, inspect, get, history, why, status, sync, prune, tail, explore, fleet, extract-decisions, decisions",
            subcmd
        )),
    }
}

async fn cmd_catalog_list(args: &[String]) -> Result<(), String> {
    let mut category: Option<String> = None;
    let mut project: Option<String> = None;
    let mut limit: usize = 50;
    let mut stale_only = false;
    let mut at_spec: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--category" | "-c" => {
                let raw = flag_value(args, "--category", i)?;
                category = Some(raw);
                i += 2;
            }
            "--project" | "-p" => {
                let raw = flag_value(args, "--project", i)?;
                project = Some(raw);
                i += 2;
            }
            "--limit" | "-l" => {
                let raw = flag_value(args, "--limit", i)?;
                limit = raw.parse().map_err(|_| {
                    format!(
                        "--limit requires a number, got '{}'. Example: --limit 20",
                        raw
                    )
                })?;
                i += 2;
            }
            "--stale-only" => {
                stale_only = true;
                i += 1;
            }
            "--at" => {
                let raw = flag_value(args, "--at", i)?;
                at_spec = Some(raw);
                i += 2;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &[
                        "--category",
                        "-c",
                        "--project",
                        "-p",
                        "--limit",
                        "-l",
                        "--stale-only",
                        "--at",
                    ],
                ));
            }
        }
    }

    let entries_val = if let Some(ref at) = at_spec {
        let db_path = Path::new(".kervan/catalog-events.db");
        if !db_path.exists() {
            writeln!(
                std::io::stdout(),
                "No catalog found at .kervan/catalog-events.db"
            )
            .map_err(|e| format!("Failed to write catalog list notice to stdout: {}", e))?;
            return Ok(());
        }
        let log = kervan_core::engine::catalog::events::CatalogEventLog::open_read_only(db_path)
            .map_err(|e| format!("Failed to open catalog events read-only: {e}"))?;
        let res = kervan_core::engine::catalog::history::state_at(&log, at)
            .map_err(|e| format!("Time-travel query failed: {e}"))?;

        let mut list = Vec::new();
        for entry in res.state.entries.values() {
            if let Some(ref cat) = category {
                if entry.category.to_string() != *cat {
                    continue;
                }
            }
            if let Some(ref prj) = project {
                if entry.provenance.project_slug != *prj {
                    continue;
                }
            }
            if let Ok(v) = serde_json::to_value(entry) {
                list.push(v);
            }
        }
        list.truncate(limit);
        serde_json::Value::Array(list)
    } else {
        // Try live daemon first
        let live_result: Result<serde_json::Value, String> = async {
            let mut conn = connect_to_daemon().await?;
            let params = serde_json::json!({
                "category": category,
                "project": project,
                "limit": limit,
            });
            conn.send_request("catalogList", params, RequestId::Number(2))
                .await
                .map_err(|e| format!("IPC send error: {}", e))?;
            let resp = conn
                .recv_message()
                .await
                .map_err(|e| format!("IPC recv error: {}", e))?;
            match resp {
                JsonRpcMessage::Response(r) => Ok(r.result),
                JsonRpcMessage::ErrorResponse(e) => Err(e.error.message),
                _ => Err("Unexpected response from daemon".to_string()),
            }
        }
        .await;

        match live_result {
            Ok(v) => v
                .get("entries")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
            Err(_) => {
                // Offline fallback: read event database first, then export jsonl
                let cat_db = Path::new(".kervan/catalog-events.db");
                let cat_file = Path::new(".kervan/catalog.jsonl");
                if !cat_db.exists() && !cat_file.exists() {
                    writeln!(
                        std::io::stdout(),
                        "No catalog found (daemon offline and .kervan/catalog-events.db / catalog.jsonl do not exist)."
                    )
                    .map_err(|e| {
                        format!("Failed to write catalog list notice to stdout: {}", e)
                    })?;
                    return Ok(());
                }

                if let Ok(store) = kervan_core::engine::catalog::CatalogStore::open(cat_file).await
                {
                    let parsed_cat = category.as_deref().and_then(|c| c.parse().ok());
                    let query = kervan_core::engine::catalog::CatalogQuery {
                        category: parsed_cat,
                        project: project.clone(),
                        limit: Some(limit),
                        ..Default::default()
                    };
                    let entries = store.query(&query).await;
                    let val_list: Vec<serde_json::Value> = entries
                        .into_iter()
                        .filter_map(|e| serde_json::to_value(e).ok())
                        .collect();
                    serde_json::Value::Array(val_list)
                } else if cat_file.exists() {
                    let content = std::fs::read_to_string(cat_file).map_err(|e| e.to_string())?;
                    let mut list = Vec::new();
                    for line in content.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(entry) = serde_json::from_str::<serde_json::Value>(trimmed) {
                            if let Some(ref cat) = category {
                                if entry.get("category").and_then(|v| v.as_str())
                                    != Some(cat.as_str())
                                {
                                    continue;
                                }
                            }
                            if let Some(ref prj) = project {
                                if entry
                                    .pointer("/provenance/project_slug")
                                    .and_then(|v| v.as_str())
                                    != Some(prj.as_str())
                                {
                                    continue;
                                }
                            }
                            list.push(entry);
                        }
                    }
                    list.truncate(limit);
                    serde_json::Value::Array(list)
                } else {
                    serde_json::Value::Array(Vec::new())
                }
            }
        }
    };

    let raw_entries = entries_val.as_array().cloned().unwrap_or_default();
    let mut rows = Vec::new();

    for entry in raw_entries {
        let cat = entry
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
            .to_string();
        let proj = entry
            .pointer("/provenance/project_slug")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
            .to_string();
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
            .to_string();
        let path = entry
            .get("relative_path")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
            .to_string();
        let urn = entry
            .get("urn")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
            .to_string();
        let display_target = if path != "-" {
            path.clone()
        } else {
            urn.clone()
        };

        let freshness = check_artifact_freshness(&display_target, None).await;
        let (badge, is_fresh) = match freshness {
            Some(v) => {
                let status_str = v
                    .get("status")
                    .or_else(|| v.get("type"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("unknown");
                match status_str {
                    "fresh" => ("🟢 Fresh", true),
                    "expired" => ("🟡 Expired", false),
                    "missing" => ("⚪ Missing", false),
                    _ => ("🔴 Stale", false),
                }
            }
            None => ("⚪ Unknown", false),
        };

        if stale_only && is_fresh {
            continue;
        }

        rows.push((cat, badge.to_string(), proj, name, display_target));
    }

    if let Some(ref at) = at_spec {
        writeln!(
            std::io::stdout(),
            "\n📋 Kervan Catalog Entries at {} ({} displayed)\n",
            at,
            rows.len()
        )
        .map_err(|e| format!("Failed to write catalog list header to stdout: {}", e))?;
    } else {
        writeln!(
            std::io::stdout(),
            "\n📋 Kervan Catalog Entries ({} displayed)\n",
            rows.len()
        )
        .map_err(|e| format!("Failed to write catalog list header to stdout: {}", e))?;
    }
    if rows.is_empty() {
        writeln!(std::io::stdout(), "No entries matched your filter.")
            .map_err(|e| format!("Failed to write catalog list notice to stdout: {}", e))?;
        return Ok(());
    }

    writeln!(
        std::io::stdout(),
        "{:<10} {:<12} {:<15} {:<28} PATH / URN",
        "CATEGORY",
        "STATUS",
        "PROJECT",
        "NAME"
    )
    .map_err(|e| format!("Failed to write catalog list header to stdout: {}", e))?;
    writeln!(
        std::io::stdout(),
        "{:-<10} {:-<12} {:-<15} {:-<28} {:-<35}",
        "",
        "",
        "",
        "",
        ""
    )
    .map_err(|e| format!("Failed to write catalog list separator to stdout: {}", e))?;
    for (cat, badge, proj, name, target) in rows {
        writeln!(
            std::io::stdout(),
            "{:<10} {:<12} {:<15} {:<28} {}",
            cat,
            badge,
            proj,
            name,
            target
        )
        .map_err(|e| format!("Failed to write catalog list row to stdout: {}", e))?;
    }
    writeln!(std::io::stdout())
        .map_err(|e| format!("Failed to write catalog list to stdout: {}", e))?;
    Ok(())
}

async fn cmd_catalog_sync(args: &[String]) -> Result<(), String> {
    let mut category: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--category" | "-c" => {
                let raw = flag_value(args, "--category", i)?;
                category = Some(raw);
                i += 2;
            }
            other => {
                return Err(unknown_flag_err(other, &["--category", "-c"]));
            }
        }
    }

    println!("\n🔄 Synchronizing Kervan Catalog Across Ecosystem Layers...\n");
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let cat_file = cwd.join(".kervan").join("catalog.jsonl");
    let store = kervan_core::engine::catalog::CatalogStore::open(&cat_file)
        .await
        .map_err(|e| format!("Failed to open catalog store: {}", e))?;
    // #330: index skills through the workspace trust gate, exactly like the
    // daemon and the Skill tool do.
    store
        .set_trust_gate(kervan_core::config::load_config().trust_gate)
        .await;

    let report = if let Some(ref cat_str) = category {
        let cat: kervan_core::engine::catalog::IndexCategory = cat_str
            .parse()
            .map_err(|e| format!("Invalid category '{}': {}", cat_str, e))?;
        store.sync_category(cat, &cwd).await
    } else {
        store.sync_all(&cwd).await
    }
    .map_err(|e| format!("Sync error: {}", e))?;

    println!("  Scanned:    {} item(s)", report.scanned);
    println!("  Registered: {} new item(s)", report.registered);
    println!("  Updated:    {} modified item(s)", report.updated);
    println!("  Unchanged:  {} item(s)", report.unchanged);
    if !report.errors.is_empty() {
        println!("  Errors ({}):", report.errors.len());
        for err in &report.errors {
            println!("    - {}", err);
        }
    }
    println!("\n✨ Sync finished.\n");
    Ok(())
}

/// Fail-closed rejection for unknown flags and stray positional arguments.
/// Names the offending argument and lists everything the subcommand accepts,
/// so a typo'd flag is reported instead of silently ignored (a mistyped
/// `--dryrun` used to fall through and run the real destructive action).
fn unknown_flag_err(arg: &str, accepted: &[&str]) -> String {
    format!(
        "Unexpected argument '{}' (accepted arguments: {}). Unknown flags and extra positional arguments are rejected instead of silently ignored — remove or correct this argument and retry.",
        arg,
        accepted.join(", ")
    )
}

/// Guard for every value-taking flag: the token after `args[i]` is returned
/// only when it exists AND is not itself a flag. Value flags used to consume
/// `args[i + 1]` unconditionally, so `--project --dry-run` silently set
/// project="--dry-run" (resolution fell back to the DEFAULT memory store)
/// while the real destructive action still ran without its `--dry-run`.
fn flag_value(args: &[String], flag: &str, i: usize) -> Result<String, String> {
    match args.get(i + 1) {
        Some(v) if !v.starts_with('-') => Ok(v.clone()),
        _ => Err(format!(
            "'{}' requires a value (got another flag or nothing)",
            flag
        )),
    }
}

fn parse_duration_to_days(s: &str) -> Result<u32, String> {
    let trimmed = s.trim().to_lowercase();
    if trimmed.ends_with('d') {
        let val = trimmed.trim_end_matches('d').trim();
        val.parse::<u32>()
            .map_err(|e| format!("Invalid days in duration '{}': {}", s, e))
    } else if trimmed.ends_with('w') {
        let val = trimmed.trim_end_matches('w').trim();
        let weeks = val
            .parse::<u32>()
            .map_err(|e| format!("Invalid weeks in duration '{}': {}", s, e))?;
        Ok(weeks * 7)
    } else if trimmed.ends_with('h') {
        let val = trimmed.trim_end_matches('h').trim();
        let hours = val
            .parse::<u32>()
            .map_err(|e| format!("Invalid hours in duration '{}': {}", s, e))?;
        Ok(hours.div_ceil(24))
    } else {
        trimmed
            .parse::<u32>()
            .map_err(|e| format!("Invalid duration '{}': {}", s, e))
    }
}

async fn cmd_catalog_prune(args: &[String]) -> Result<(), String> {
    let mut keep: usize = 10;
    let mut max_age_days: Option<u32> = None;
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--keep" | "-k" => {
                let raw = flag_value(args, "--keep", i)?;
                keep = raw.parse().map_err(|_| {
                    format!("--keep requires a number, got '{}'. Example: --keep 5", raw)
                })?;
                i += 2;
            }
            "--older-than" => {
                let raw = flag_value(args, "--older-than", i)?;
                let days = parse_duration_to_days(&raw)?;
                max_age_days = Some(days);
                i += 2;
            }
            "--dry-run" | "-n" => {
                dry_run = true;
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["--keep", "-k", "--older-than", "--dry-run", "-n"],
                ));
            }
        }
    }

    let age_msg = match max_age_days {
        Some(d) => format!("{}d", d),
        None => "none".to_string(),
    };
    println!(
        "\n🧹 Pruning Catalog Deliverables (keep: {}, older_than: {}, dry_run: {})\n",
        keep, age_msg, dry_run
    );

    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let artifact_layer = kervan_core::engine::catalog::layers::ArtifactLayer::with_retention(
        kervan_core::engine::catalog::naming::ArtifactRetention {
            keep_last: keep,
            max_age_days,
        },
    );

    let candidate_dirs = [
        cwd.join("docs").join("history"),
        cwd.join(".kervan").join("history"),
        cwd.join("artifacts"),
    ];

    let mut total_deleted = 0;
    let mut error_count = 0usize;
    for dir in candidate_dirs {
        if dir.exists() {
            if dry_run {
                println!("  [Dry-run] Would inspect and prune: {}", dir.display());
            } else {
                match artifact_layer.prune_directory(&dir).await {
                    Ok(n) => {
                        if n > 0 {
                            println!("  Pruned {} old run(s) in {}", n, dir.display());
                            total_deleted += n;
                        }
                    }
                    Err(e) => {
                        eprintln!("  Error pruning {}: {}", dir.display(), e);
                        error_count += 1;
                    }
                }
            }
        }
    }

    // Compact catalog
    let cat_file = cwd.join(".kervan").join("catalog.jsonl");
    let cat_db = cwd.join(".kervan").join("catalog-events.db");
    if (cat_file.exists() || cat_db.exists()) && !dry_run {
        match kervan_core::engine::catalog::CatalogStore::open(&cat_file).await {
            Ok(store) => {
                let all = store.list_all().await;
                let mut removed_entries = 0;
                for entry in all {
                    if entry.category != kervan_core::engine::catalog::IndexCategory::Artifact {
                        continue;
                    }
                    let full = cwd.join(&entry.relative_path);
                    if !full.exists() && !full.is_symlink() {
                        match store.remove(&entry.urn).await {
                            Ok(Some(_)) => removed_entries += 1,
                            Err(e) => {
                                eprintln!("  Error removing catalog record {}: {}", entry.urn, e);
                                error_count += 1;
                            }
                            Ok(None) => {}
                        }
                    }
                }
                if let Err(e) = store.compact().await {
                    eprintln!("  Error compacting catalog index: {}", e);
                    error_count += 1;
                }
                if removed_entries > 0 {
                    println!(
                        "  Compacted catalog index: removed {} missing deliverable record(s).",
                        removed_entries
                    );
                }
            }
            Err(e) => {
                eprintln!("  Error opening catalog store for compaction: {}", e);
                error_count += 1;
            }
        }
    }

    println!("{}", prune_summary_line(total_deleted, error_count));
    if error_count > 0 {
        return Err(format!(
            "prune hit {} error(s) — see the logged errors above; deleted so far: {}",
            error_count, total_deleted
        ));
    }
    Ok(())
}

// Pure seam so the success-vs-error styling is regression-tested; the
// summary prints even on the Err path, so a celebratory ✨ next to
// "N error(s)" would read as a clean run.
fn prune_summary_line(total_deleted: usize, error_count: usize) -> String {
    if error_count > 0 {
        format!(
            "\n⚠ Prune finished with errors. Total files deleted: {}, {} error(s) — see log\n",
            total_deleted, error_count
        )
    } else {
        format!(
            "\n✨ Pruning complete. Total files deleted: {}\n",
            total_deleted
        )
    }
}

fn format_event_record(
    seq: i64,
    recorded_at: &str,
    event_type: &str,
    stream_id: &str,
    version: i64,
    payload: &str,
) -> String {
    let summary = if let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) {
        let urn = v.pointer("/entry/urn").and_then(|u| u.as_str());
        let path = v.pointer("/entry/relative_path").and_then(|p| p.as_str());
        match (urn, path) {
            (Some(u), Some(p)) => format!(" -> {} ({})", u, p),
            (Some(u), None) => format!(" -> {}", u),
            (None, Some(p)) => format!(" -> {}", p),
            (None, None) => String::new(),
        }
    } else {
        String::new()
    };
    format!(
        "[{:>5}] {:<20} | {:<24} | {} (v{}){}",
        seq, recorded_at, event_type, stream_id, version, summary
    )
}

async fn cmd_catalog_tail(args: &[String]) -> Result<(), String> {
    let mut from_seq: Option<i64> = None;
    let mut follow = false;
    let mut limit: usize = 50;
    let mut stream_prefix: Option<String> = None;
    let mut event_types: Option<Vec<String>> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                let raw = flag_value(args, "--from", i)?;
                let seq: i64 = raw.parse().map_err(|_| {
                    format!(
                        "--from requires a sequence number, got '{}'. Example: --from 20",
                        raw
                    )
                })?;
                from_seq = Some(seq);
                i += 2;
            }
            "--follow" | "-f" => {
                follow = true;
                i += 1;
            }
            "--limit" | "-n" => {
                let raw = flag_value(args, "--limit", i)?;
                limit = raw.parse().map_err(|_| {
                    format!(
                        "--limit requires a number, got '{}'. Example: --limit 20",
                        raw
                    )
                })?;
                i += 2;
            }
            "--prefix" => {
                let raw = flag_value(args, "--prefix", i)?;
                stream_prefix = Some(raw);
                i += 2;
            }
            "--type" => {
                let raw = flag_value(args, "--type", i)?;
                event_types.get_or_insert_with(Vec::new).push(raw);
                i += 2;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &[
                        "--from", "--follow", "-f", "--limit", "-n", "--prefix", "--type",
                    ],
                ));
            }
        }
    }

    // Try live daemon first
    let live_attempt = async {
        let mut conn = connect_to_daemon().await?;
        let params = serde_json::json!({
            "from_seq": from_seq,
            "stream_prefix": stream_prefix,
            "event_types": event_types,
        });
        conn.send_request("catalogWatch", params, RequestId::Number(1))
            .await
            .map_err(|e| format!("IPC send error: {}", e))?;
        let resp = conn
            .recv_message()
            .await
            .map_err(|e| format!("IPC recv error: {}", e))?;
        match resp {
            JsonRpcMessage::Response(_) => Ok(conn),
            JsonRpcMessage::ErrorResponse(e) => Err(e.error.message),
            _ => Err("Unexpected response from daemon".to_string()),
        }
    }
    .await;

    match live_attempt {
        Ok(mut conn) => {
            writeln!(
                std::io::stdout(),
                "Tailing catalog events via live daemon..."
            )
            .map_err(|e| format!("Failed to write catalog tail header to stdout: {}", e))?;
            let mut delivered = 0;
            loop {
                match conn.recv_message().await {
                    Ok(JsonRpcMessage::Notification(notif)) if notif.method == "catalog/event" => {
                        let seq = notif
                            .params
                            .get("seq")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0);
                        let recorded_at = notif
                            .params
                            .get("recorded_at")
                            .and_then(|v| v.as_str())
                            .unwrap_or("-");
                        let event_type = notif
                            .params
                            .get("event_type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("-");
                        let stream_id = notif
                            .params
                            .get("stream_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("-");
                        let version = notif
                            .params
                            .get("version")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0);
                        let payload = notif
                            .params
                            .get("payload")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        writeln!(
                            std::io::stdout(),
                            "{}",
                            format_event_record(
                                seq,
                                recorded_at,
                                event_type,
                                stream_id,
                                version,
                                payload
                            )
                        )
                        .map_err(|e| format!("Failed to write catalog event to stdout: {}", e))?;
                        delivered += 1;
                        if !follow && delivered >= limit {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("Connection closed: {}", e);
                        break;
                    }
                }
            }
            Ok(())
        }
        Err(_) => {
            // Offline fallback: direct SQLite read
            let db_path = Path::new(".kervan/catalog-events.db");
            if !db_path.exists() {
                return Err("Catalog event database not found at .kervan/catalog-events.db and daemon is offline".into());
            }
            let log = kervan_core::engine::catalog::events::CatalogEventLog::open(db_path)
                .map_err(|e| format!("Failed to open catalog event log: {e}"))?;
            let filter = kervan_core::engine::catalog::events::WatchFilter {
                stream_prefix,
                event_types,
            };

            if follow {
                writeln!(
                    std::io::stdout(),
                    "Tailing catalog events via SQLite WAL (offline)..."
                )
                .map_err(|e| format!("Failed to write catalog tail header to stdout: {}", e))?;
                let mut watcher =
                    kervan_core::engine::catalog::events::EventWatcher::new(log, from_seq, filter)
                        .map_err(|e| format!("Failed to create watcher: {e}"))?;
                while let Ok(Some(ev)) = watcher.next_event().await {
                    writeln!(
                        std::io::stdout(),
                        "{}",
                        format_event_record(
                            ev.seq,
                            &ev.recorded_at,
                            &ev.event_type,
                            &ev.stream_id,
                            ev.version,
                            &ev.payload
                        )
                    )
                    .map_err(|e| format!("Failed to write catalog event to stdout: {}", e))?;
                }
            } else {
                let events = log
                    .read_all_filtered(from_seq, Some(limit), &filter)
                    .map_err(|e| format!("Failed to read events: {e}"))?;
                for ev in events {
                    writeln!(
                        std::io::stdout(),
                        "{}",
                        format_event_record(
                            ev.seq,
                            &ev.recorded_at,
                            &ev.event_type,
                            &ev.stream_id,
                            ev.version,
                            &ev.payload
                        )
                    )
                    .map_err(|e| format!("Failed to write catalog event to stdout: {}", e))?;
                }
            }
            Ok(())
        }
    }
}

async fn cmd_catalog_inspect(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut at_spec = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--at" => {
                let raw = flag_value(args, "--at", i)?;
                at_spec = Some(raw);
                i += 2;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["--at", "--json", "<urn_or_path>"],
                ));
            }
        }
    }

    let urn_or_path = target.ok_or_else(|| {
        "Usage: kervan-team catalog inspect <urn_or_path> [--at <seq|timestamp>] [--json]"
            .to_string()
    })?;

    let entry_val = if let Some(ref at) = at_spec {
        let db_path = Path::new(".kervan/catalog-events.db");
        if !db_path.exists() {
            return Err("Catalog event database not found at .kervan/catalog-events.db".into());
        }
        let log = kervan_core::engine::catalog::events::CatalogEventLog::open_read_only(db_path)
            .map_err(|e| format!("Failed to open catalog events read-only: {e}"))?;
        let res = kervan_core::engine::catalog::history::state_at(&log, at)
            .map_err(|e| format!("Time-travel query failed: {e}"))?;
        if let Some(ref notice) = res.info.notice {
            println!("Notice: {}", notice);
        }

        let entry = if urn_or_path.starts_with("urn:kervan:") {
            res.state.entries.get(&urn_or_path).cloned()
        } else {
            let p = Path::new(&urn_or_path);
            let clean_p = p.strip_prefix("./").unwrap_or(p);
            res.state
                .entries
                .values()
                .find(|e| e.relative_path == clean_p || e.relative_path == p)
                .cloned()
        };

        let e = entry
            .ok_or_else(|| format!("Entry not found in catalog at {}: {}", at, urn_or_path))?;
        serde_json::to_value(e).map_err(|err| err.to_string())?
    } else {
        // Try live daemon first
        let live_result: Result<serde_json::Value, String> = async {
            let mut conn = connect_to_daemon().await?;
            let params = serde_json::json!({
                "urn_or_path": urn_or_path,
            });
            conn.send_request("catalogGet", params, RequestId::Number(2))
                .await
                .map_err(|e| format!("IPC send error: {}", e))?;
            let resp = conn
                .recv_message()
                .await
                .map_err(|e| format!("IPC recv error: {}", e))?;
            match resp {
                JsonRpcMessage::Response(r) => Ok(r.result),
                JsonRpcMessage::ErrorResponse(e) => Err(e.error.message),
                _ => Err("Unexpected response from daemon".to_string()),
            }
        }
        .await;

        match live_result {
            Ok(v) => v,
            Err(_) => {
                // Offline fallback: read database then export
                let cat_db = Path::new(".kervan/catalog-events.db");
                let cat_file = Path::new(".kervan/catalog.jsonl");
                if !cat_db.exists() && !cat_file.exists() {
                    return Err(format!(
                        "Entry '{}' not found (daemon offline and catalog database/file does not exist).",
                        urn_or_path
                    ));
                }

                if let Ok(store) = kervan_core::engine::catalog::CatalogStore::open(cat_file).await
                {
                    let entry_opt = if urn_or_path.starts_with("urn:kervan:") {
                        store.get(&urn_or_path).await
                    } else {
                        let p = Path::new(&urn_or_path);
                        let clean_p = p.strip_prefix("./").unwrap_or(p);
                        match store.find_by_path(clean_p).await {
                            Some(e) => Some(e),
                            None => store.find_by_path(p).await,
                        }
                    };

                    if let Some(entry) = entry_opt {
                        serde_json::to_value(entry).map_err(|e| e.to_string())?
                    } else if cat_file.exists() {
                        let content =
                            std::fs::read_to_string(cat_file).map_err(|e| e.to_string())?;
                        let mut found = None;
                        for line in content.lines() {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Ok(entry) = serde_json::from_str::<serde_json::Value>(trimmed) {
                                let urn_match =
                                    entry.get("urn").and_then(|v| v.as_str()) == Some(&urn_or_path);
                                let path_match =
                                    entry.get("relative_path").and_then(|v| v.as_str())
                                        == Some(&urn_or_path);
                                if urn_match || path_match {
                                    found = Some(entry);
                                    break;
                                }
                            }
                        }
                        found
                            .ok_or_else(|| format!("Entry not found in catalog: {}", urn_or_path))?
                    } else {
                        return Err(format!("Entry not found in catalog: {}", urn_or_path));
                    }
                } else if cat_file.exists() {
                    let content = std::fs::read_to_string(cat_file).map_err(|e| e.to_string())?;
                    let mut found = None;
                    for line in content.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(entry) = serde_json::from_str::<serde_json::Value>(trimmed) {
                            let urn_match =
                                entry.get("urn").and_then(|v| v.as_str()) == Some(&urn_or_path);
                            let path_match = entry.get("relative_path").and_then(|v| v.as_str())
                                == Some(&urn_or_path);
                            if urn_match || path_match {
                                found = Some(entry);
                                break;
                            }
                        }
                    }
                    found.ok_or_else(|| format!("Entry not found in catalog: {}", urn_or_path))?
                } else {
                    return Err(format!("Entry not found in catalog: {}", urn_or_path));
                }
            }
        }
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&entry_val).unwrap_or_default()
        );
        return Ok(());
    }

    println!("\n🔍 Catalog Entry Details\n");
    println!(
        "URN:           {}",
        entry_val.get("urn").and_then(|v| v.as_str()).unwrap_or("-")
    );
    println!(
        "Name:          {}",
        entry_val
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Category:      {}",
        entry_val
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Path:          {}",
        entry_val
            .get("relative_path")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Content Hash:  {}",
        entry_val
            .get("content_hash")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Size (bytes):  {}",
        entry_val
            .get("size_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
    );
    println!(
        "Created:       {}",
        entry_val
            .get("created_at")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Updated:       {}",
        entry_val
            .get("updated_at")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    if let Some(prov) = entry_val.get("provenance") {
        println!("Provenance:");
        println!(
            "  Project:     {} (dirty: {})",
            prov.get("project_slug")
                .and_then(|v| v.as_str())
                .unwrap_or("-"),
            prov.get("git_dirty")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        );
        println!(
            "  Git Commit:  {}",
            prov.get("git_commit")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
        );
        println!(
            "  Team ID:     {}",
            prov.get("team_id")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
        );
        println!(
            "  Agent ID:    {}",
            prov.get("agent_id")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
        );
        println!(
            "  Model:       {}",
            prov.get("generator_model")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
        );
    }
    if let Some(meta) = entry_val.get("metadata") {
        if meta.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
            println!(
                "Metadata:      {}",
                serde_json::to_string_pretty(meta).unwrap_or_default()
            );
        }
    }
    println!();
    Ok(())
}

async fn cmd_catalog_history(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut at_spec = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--at" => {
                let raw = flag_value(args, "--at", i)?;
                at_spec = Some(raw);
                i += 2;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["--at", "--json", "<urn_or_path>"],
                ));
            }
        }
    }

    let target_urn = target.ok_or_else(|| {
        "Usage: kervan-team catalog history <urn_or_path> [--at <seq|timestamp>] [--json]"
            .to_string()
    })?;

    let db_path = Path::new(".kervan/catalog-events.db");
    if !db_path.exists() {
        return Err(format!(
            "Catalog event database not found at '{}'",
            db_path.display()
        ));
    }
    let log = kervan_core::engine::catalog::events::CatalogEventLog::open_read_only(db_path)
        .map_err(|e| format!("Failed to open catalog events read-only: {e}"))?;

    let max_seq = if let Some(ref at) = at_spec {
        if let Ok(seq) = at.trim().parse::<i64>() {
            Some(seq)
        } else {
            log.find_seq_by_timestamp(at).map_err(|e| e.to_string())?
        }
    } else {
        None
    };

    let resolved_urn = if target_urn.starts_with("urn:kervan:") {
        target_urn
    } else {
        let head_seq = log.last_seq().map_err(|e| e.to_string())?;
        let res = kervan_core::engine::catalog::history::state_at_seq(&log, head_seq)
            .map_err(|e| e.to_string())?;
        let p = Path::new(&target_urn);
        let clean = p.strip_prefix("./").unwrap_or(p);
        res.state
            .entries
            .values()
            .find(|e| e.relative_path == clean || e.relative_path == p)
            .map(|e| e.urn.clone())
            .ok_or_else(|| format!("Could not resolve path '{}' to a catalog URN.", target_urn))?
    };

    let raw_events = log
        .read_history_for_urn(&resolved_urn, max_seq)
        .map_err(|e| e.to_string())?;

    let records: Vec<kervan_core::engine::catalog::history::HistoryRecord> = raw_events
        .iter()
        .map(kervan_core::engine::catalog::history::HistoryRecord::from_event)
        .collect();

    if json {
        let j = kervan_core::engine::catalog::history::render_history_json(&resolved_urn, &records);
        println!("{}", serde_json::to_string_pretty(&j).unwrap_or_default());
    } else {
        println!(
            "{}",
            kervan_core::engine::catalog::history::render_history_text(&resolved_urn, &records)
        );
    }
    Ok(())
}

async fn cmd_catalog_why(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut at_spec = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--at" => {
                let raw = flag_value(args, "--at", i)?;
                at_spec = Some(raw);
                i += 2;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["--at", "--json", "<urn_or_path>"],
                ));
            }
        }
    }

    let target_urn = target.ok_or_else(|| {
        "Usage: kervan-team catalog why <urn_or_path> [--at <seq|timestamp>] [--json]".to_string()
    })?;

    let db_path = Path::new(".kervan/catalog-events.db");
    if !db_path.exists() {
        return Err(format!(
            "Catalog event database not found at '{}'",
            db_path.display()
        ));
    }
    let log = kervan_core::engine::catalog::events::CatalogEventLog::open_read_only(db_path)
        .map_err(|e| format!("Failed to open catalog events read-only: {e}"))?;

    let (res, max_seq) = if let Some(ref at) = at_spec {
        let r = kervan_core::engine::catalog::history::state_at(&log, at)
            .map_err(|e| format!("Replay failed: {e}"))?;
        let s = r.info.effective_seq;
        (r, Some(s))
    } else {
        let head_seq = log.last_seq().map_err(|e| e.to_string())?;
        let r = kervan_core::engine::catalog::history::state_at_seq(&log, head_seq)
            .map_err(|e| format!("Replay failed: {e}"))?;
        (r, None)
    };

    if let Some(ref notice) = res.info.notice {
        println!("Notice: {}", notice);
    }

    let resolved_urn = if target_urn.starts_with("urn:kervan:") {
        target_urn
    } else {
        let p = Path::new(&target_urn);
        let clean = p.strip_prefix("./").unwrap_or(p);
        res.state
            .entries
            .values()
            .find(|e| e.relative_path == clean || e.relative_path == p)
            .map(|e| e.urn.clone())
            .ok_or_else(|| format!("Could not resolve path '{}' to a catalog URN.", target_urn))?
    };

    let events = log
        .read_up_to_seq(max_seq.unwrap_or(i64::MAX))
        .map_err(|e| e.to_string())?;

    let graph = kervan_core::engine::catalog::history::CausalityGraph::build_from_events(&events)
        .map_err(|e| format!("Failed to build causality graph: {e}"))?;

    let explanation = graph
        .why(&resolved_urn, Some(&res.state))
        .map_err(|e| format!("Why explanation error: {e}"))?;

    if json {
        let j = kervan_core::engine::catalog::history::render_why_json(&explanation);
        println!("{}", serde_json::to_string_pretty(&j).unwrap_or_default());
    } else {
        println!(
            "{}",
            kervan_core::engine::catalog::history::render_why_text(&explanation)
        );
    }
    Ok(())
}

async fn cmd_catalog_explore(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut db_path = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                let raw = flag_value(args, "--db", i)?;
                db_path = Some(raw);
                i += 2;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(other, &["--db", "<urn_or_path>"]));
            }
        }
    }

    let target_urn_or_path = target.ok_or_else(|| {
        "Usage: kervan-team catalog explore <urn_or_path> [--db <events.db>]".to_string()
    })?;

    let custom_path = db_path.as_deref().map(Path::new);
    kervan_core::engine::team::tui_navigator::launch_navigator(&target_urn_or_path, custom_path)
}

async fn check_artifact_freshness(
    urn_or_path: &str,
    catalog_path_override: Option<&Path>,
) -> Option<serde_json::Value> {
    let current_dir = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".".to_string());

    if catalog_path_override.is_none() {
        let live_result: Result<serde_json::Value, String> = async {
            let mut conn = connect_to_daemon().await?;
            let params = serde_json::json!({
                "urn_or_path": urn_or_path,
                "cwd": current_dir,
            });
            conn.send_request("catalogFreshness", params, RequestId::Number(3))
                .await
                .map_err(|e| format!("IPC send error: {}", e))?;
            let resp = conn
                .recv_message()
                .await
                .map_err(|e| format!("IPC recv error: {}", e))?;
            match resp {
                JsonRpcMessage::Response(r) => Ok(r.result),
                JsonRpcMessage::ErrorResponse(e) => Err(e.error.message),
                _ => Err("Unexpected response from daemon".to_string()),
            }
        }
        .await;

        if let Ok(val) = live_result {
            return Some(val);
        }
    }

    let default_cat_file = PathBuf::from(".kervan/catalog.jsonl");
    let cat_file = catalog_path_override.unwrap_or(&default_cat_file);
    let cat_db = cat_file.with_file_name("catalog-events.db");

    if cat_file.exists() || cat_db.exists() {
        if let Ok(store) = kervan_core::engine::catalog::CatalogStore::open(cat_file).await {
            let default_root = PathBuf::from(".");
            let root = catalog_path_override
                .and_then(|p| p.parent())
                .unwrap_or(&default_root);
            let status = if urn_or_path.starts_with("urn:kervan:") {
                store.check_freshness(urn_or_path, root, None).await
            } else {
                let p = Path::new(urn_or_path);
                let clean_p = p.strip_prefix("./").unwrap_or(p);
                match store.find_freshness_by_path(clean_p, root, None).await {
                    Some(s) => Some(s),
                    None => store.find_freshness_by_path(p, root, None).await,
                }
            };

            if let Some(st) = status {
                return serde_json::to_value(&st).ok();
            }
        }
    }

    None
}

async fn cmd_catalog_status(urn_or_path: &str) -> Result<(), String> {
    cmd_catalog_status_in(urn_or_path, None).await
}

async fn cmd_catalog_status_in(
    urn_or_path: &str,
    catalog_path_override: Option<&Path>,
) -> Result<(), String> {
    let status_val = check_artifact_freshness(urn_or_path, catalog_path_override)
        .await
        .ok_or_else(|| format!("Entry '{}' not found in catalog.", urn_or_path))?;

    println!("\n🌿 Catalog Freshness Status for: {}\n", urn_or_path);
    let type_str = status_val
        .get("status")
        .or_else(|| status_val.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    match type_str {
        "fresh" => {
            println!("Status:       ✅ FRESH");
            println!("Description:  Artifact matches upstream inputs and git commit exactly.");
        }
        "stale" => {
            println!("Status:       ⚠️  STALE");
            if let Some(details) = status_val.get("details") {
                let reason_type = details
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                println!("Reason:       {}", reason_type);
                if let Some(msg) = details.get("message").and_then(|v| v.as_str()) {
                    println!("Details:      {}", msg);
                }
            }
        }
        "expired" => {
            println!("Status:       ⏰ EXPIRED (TTL elapsed)");
        }
        "dirty" => {
            println!("Status:       🚨 DIRTY (Upstream dependency changed)");
        }
        "missing" => {
            println!("Status:       ❌ MISSING (File does not exist on disk)");
        }
        other => {
            println!("Status:       {}", other);
        }
    }
    println!();
    Ok(())
}

async fn cmd_catalog_fleet(args: &[String]) -> Result<(), String> {
    cmd_catalog_fleet_in(args, None).await
}

async fn cmd_catalog_fleet_in(
    args: &[String],
    registry_override: Option<std::sync::Arc<kervan_core::engine::projects::ProjectRegistry>>,
) -> Result<(), String> {
    // Standard fail-closed loop: a typo'd `--jsn` used to be silently ignored
    // by the any() scan and the command ran in text mode.
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(other, &["--json"]));
            }
        }
    }

    if let Some(registry) = registry_override {
        let fed = kervan_core::engine::catalog::FederatedCatalog::new(registry);
        let report = fed
            .fleet_status()
            .await
            .map_err(|e| format!("Failed to aggregate fleet catalog status: {}", e))?;
        write_report_into(&mut std::io::stdout(), &report, as_json)?;
        return Ok(());
    }

    // Try live daemon first
    let live_result: Result<serde_json::Value, String> = async {
        let mut conn = connect_to_daemon().await?;
        conn.send_request(
            "catalogFleetStatus",
            serde_json::json!({}),
            RequestId::Number(10),
        )
        .await
        .map_err(|e| format!("IPC send error: {}", e))?;
        let resp = conn
            .recv_message()
            .await
            .map_err(|e| format!("IPC recv error: {}", e))?;
        match resp {
            JsonRpcMessage::Response(r) => Ok(r.result),
            JsonRpcMessage::ErrorResponse(e) => Err(e.error.message),
            _ => Err("Unexpected response from daemon".to_string()),
        }
    }
    .await;

    if let Ok(val) = live_result {
        render_fleet_result(val, as_json)?;
        return Ok(());
    }
    if let Err(e) = &live_result {
        eprintln!(
            "Warning: live daemon unreachable ({e}); aggregating from the \
             local registry instead — output may not match the running fleet."
        );
    }

    let registry = std::sync::Arc::new(kervan_core::engine::projects::ProjectRegistry::new());
    let fed = kervan_core::engine::catalog::FederatedCatalog::new(registry);
    let report = fed
        .fleet_status()
        .await
        .map_err(|e| format!("Failed to aggregate fleet catalog status: {}", e))?;

    write_report_into(&mut std::io::stdout(), &report, as_json)?;

    Ok(())
}

/// Render a live-daemon fleet status payload.
///
/// A daemon that answers OK but with a payload this CLI cannot deserialize
/// (version skew during rolling upgrades) must not render as an empty
/// success: the raw JSON is still printed and the skew is explained on
/// stderr, so the operator keeps the data and the failure stays loud.
fn render_fleet_result(val: serde_json::Value, as_json: bool) -> Result<(), String> {
    render_fleet_result_into(&mut std::io::stdout(), &mut std::io::stderr(), val, as_json)
}

// Writer-injected core so tests can assert the actual rendered output instead
// of only the Ok/Err shape (the printer owns no fallback behavior of its own).
fn render_fleet_result_into(
    out: &mut impl std::io::Write,
    err: &mut impl std::io::Write,
    val: serde_json::Value,
    as_json: bool,
) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(&val)
        .map_err(|e| format!("Failed to serialize fleet status payload: {}", e))?;
    if as_json {
        writeln!(out, "{}", raw)
            .map_err(|e| format!("Failed to write fleet status JSON to stdout: {}", e))?;
        return Ok(());
    }
    match serde_json::from_value::<kervan_core::engine::catalog::FleetStatusReport>(val) {
        Ok(report) => write!(out, "{}", report.render_text())
            .map_err(|e| format!("Failed to write fleet status table to stdout: {}", e))?,
        Err(e) => {
            writeln!(
                err,
                "Warning: daemon fleet status schema does not match this CLI \
                 (deserialization failed: {}). Printing raw JSON instead — \
                 upgrade the CLI binary and the daemon together.",
                e
            )
            .map_err(|e| format!("Failed to write fleet status warning to stderr: {}", e))?;
            writeln!(out, "{}", raw)
                .map_err(|e| format!("Failed to write fleet status JSON to stdout: {}", e))?;
        }
    }
    Ok(())
}

/// Render an aggregated `FleetStatusReport` (the registry_override and
/// offline-fallback `catalog fleet` branches) without panicking on a closed
/// pipe — the sibling flows `render_fleet_result_into` already covers.
///
/// JSON is re-serialized here instead of going through
/// `FleetStatusReport::render_json`, which swallows serialization errors
/// into `"{}"`; the explicit path keeps that failure loud.
fn write_report_into(
    out: &mut impl std::io::Write,
    val: &kervan_core::engine::catalog::FleetStatusReport,
    as_json: bool,
) -> Result<(), String> {
    if as_json {
        let raw = serde_json::to_string_pretty(val)
            .map_err(|e| format!("Failed to serialize fleet status report: {}", e))?;
        writeln!(out, "{}", raw)
            .map_err(|e| format!("Failed to write fleet status JSON to stdout: {}", e))?;
        return Ok(());
    }
    write!(out, "{}", val.render_text())
        .map_err(|e| format!("Failed to write fleet status table to stdout: {}", e))?;
    Ok(())
}

fn resolve_memory_path(project_arg: Option<&str>) -> PathBuf {
    if let Some(slug) = project_arg {
        let p = PathBuf::from(slug);
        if p.extension().is_some_and(|ext| ext == "jsonl") {
            return p;
        }
        if p.exists() {
            return p.join(".kervan").join("memory.jsonl");
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        let projects_file = PathBuf::from(&home).join(".kervan").join("projects.json");
        if let Ok(content) = std::fs::read_to_string(&projects_file) {
            if let Ok(entries) =
                serde_json::from_str::<Vec<kervan_core::engine::projects::ProjectEntry>>(&content)
            {
                if let Some(entry) = entries
                    .iter()
                    .find(|e| e.id.starts_with(slug) || e.cwd.ends_with(slug))
                {
                    return PathBuf::from(&entry.cwd)
                        .join(".kervan")
                        .join("memory.jsonl");
                }
            }
        }
    }
    let local = Path::new(".kervan/memory.jsonl");
    if local.exists() {
        return local.to_path_buf();
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".kervan").join("memory.jsonl")
}

async fn cmd_decisions(args: &[String]) -> Result<(), String> {
    let mut project = None;
    let mut category_filter = Some("decision".to_string());
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "list" => {
                i += 1;
            }
            "--project" | "-p" => {
                let raw = flag_value(args, "--project", i)?;
                project = Some(raw);
                i += 2;
            }
            "--category" | "-c" => {
                let raw = flag_value(args, "--category", i)?;
                if raw.to_lowercase() == "all" {
                    category_filter = None;
                } else {
                    category_filter = Some(raw);
                }
                i += 2;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["list", "--project", "-p", "--category", "-c", "--json"],
                ));
            }
        }
    }

    let mem_path = resolve_memory_path(project.as_deref());
    if !mem_path.exists() {
        if as_json {
            println!("[]");
        } else {
            println!("No memory file found at '{}'.", mem_path.display());
        }
        return Ok(());
    }

    let store = kervan_core::engine::memory::MemoryStore::load_with_path(mem_path.clone());
    let all_entries = store.list().await;
    let filtered: Vec<&kervan_core::engine::memory::MemoryEntry> = all_entries
        .iter()
        .filter(|e| !e.archived)
        .filter(|e| {
            if let Some(ref cat_str) = category_filter {
                let target_cat = kervan_core::engine::memory::parse_category(cat_str);
                e.category == target_cat
            } else {
                true
            }
        })
        .collect();

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&filtered).unwrap_or_default()
        );
        return Ok(());
    }

    if filtered.is_empty() {
        println!("No matching decisions in memory ({})", mem_path.display());
        return Ok(());
    }

    println!(
        "\nDecisions & Architectural Memory ({})",
        mem_path.display()
    );
    println!("{:-<100}", "");
    println!(
        "{:<10} {:<6} {:<6} {:<40} {:<34}",
        "ID", "IMP", "RECALL", "SOURCE", "CONTENT"
    );
    println!("{:-<100}", "");

    for e in &filtered {
        let content_snippet = if e.content.chars().count() > 32 {
            let truncated: String = e.content.chars().take(32).collect();
            format!("{}...", truncated)
        } else {
            e.content.clone()
        };
        let source_snippet = if e.source.chars().count() > 38 {
            let truncated: String = e.source.chars().take(38).collect();
            format!("{}...", truncated)
        } else {
            e.source.clone()
        };

        println!(
            "{:<10} {:<6.2} {:<6} {:<40} {:<34}",
            e.id, e.importance, e.recall_count, source_snippet, content_snippet
        );
    }
    println!("{:-<100}", "");
    println!("Total: {} entry/entries\n", filtered.len());

    Ok(())
}

async fn cmd_catalog_extract_decisions(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut project = None;
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--project" | "-p" => {
                let raw = flag_value(args, "--project", i)?;
                project = Some(raw);
                i += 2;
            }
            "--dry-run" | "-n" => {
                dry_run = true;
                i += 1;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["<urn_or_file_path>", "--project", "-p", "--dry-run", "-n"],
                ));
            }
        }
    }

    let target_spec = target.ok_or_else(|| {
        "Usage: kervan-team catalog extract-decisions <urn_or_file_path> [--project <slug>] [--dry-run]".to_string()
    })?;
    if target_spec.trim().is_empty() {
        return Err(
            "extract-decisions: target must be a catalog artifact URN or a file \
             path — got an empty value."
                .to_string(),
        );
    }

    // Resolve file path and URN
    let (file_path, urn) = if target_spec.starts_with("urn:kervan:") {
        let db_path = Path::new(".kervan/catalog-events.db");
        if !db_path.exists() {
            return Err(format!(
                "Catalog event database not found at '{}'",
                db_path.display()
            ));
        }
        let log = kervan_core::engine::catalog::events::CatalogEventLog::open_read_only(db_path)
            .map_err(|e| format!("Failed to open catalog events: {e}"))?;
        let head_seq = log.last_seq().map_err(|e| e.to_string())?;
        let state_res = kervan_core::engine::catalog::history::state_at_seq(&log, head_seq)
            .map_err(|e| e.to_string())?;
        let entry = state_res
            .state
            .entries
            .get(&target_spec)
            .ok_or_else(|| format!("URN '{}' not found in catalog.", target_spec))?;
        // Rebuild the decision provenance key exactly as the harvest pipeline
        // mints it (agent id + pointer rel path), so re-extracting a
        // pipeline-recorded deliverable UPDATES the existing decision memory
        // instead of inserting a duplicate. Entries without pointer provenance
        // (mesh CAS publications, layer scans, legacy imports) keep the raw
        // catalog URN.
        let decision_urn = kervan_core::engine::memory::decision_provenance_urn_from_entry(entry)
            .unwrap_or_else(|| {
                // State the CONSEQUENCE, not just the mechanism: catalog URNs
                // embed the per-persist timestamped versioned file name, so a
                // later revision of this artifact lands under a new URN and is
                // stored as a SEPARATE decision entry — the exact duplication
                // this command's shared keying exists to prevent.
                eprintln!(
                    "Warning: entry '{}' has no pointer_path/agent_id provenance; \
                     decisions are keyed on the raw catalog URN '{}'. Future \
                     revisions of this artifact (new catalog URNs) will be \
                     stored as separate decision entries, not updates.",
                    entry.name, target_spec
                );
                target_spec.clone()
            });
        (entry.relative_path.clone(), decision_urn)
    } else {
        let p = PathBuf::from(&target_spec);
        // Ad-hoc files have no agent identity, so exact parity with
        // pipeline records is impossible; they key on the path as given
        // inside the `local:` namespace. Using the full path (not the bare
        // file name) keeps same-stem files in different directories distinct,
        // and build_urn keeps sanitization consistent with pipeline keys.
        let synthetic_urn = kervan_core::engine::catalog::IndexEntry::build_urn(
            kervan_core::engine::catalog::IndexCategory::Artifact,
            "local",
            &target_spec,
        );
        (p, synthetic_urn)
    };

    if !file_path.exists() {
        return Err(format!(
            "Deliverable file not found at '{}'",
            file_path.display()
        ));
    }

    let content = tokio::fs::read_to_string(&file_path)
        .await
        .map_err(|e| format!("Failed to read file '{}': {e}", file_path.display()))?;

    let decisions =
        kervan_core::engine::memory::DecisionExtractor::extract(&content, Some(&file_path));
    if decisions.is_empty() {
        println!(
            "No architectural decisions detected in '{}'.\nTip: Ensure document contains standard ADR/RFC headers (## Context, ## Decision, ## Consequences) or frontmatter (type: adr|rfc).",
            file_path.display()
        );
        return Ok(());
    }

    println!(
        "\nExtracted {} decision(s) from '{}':",
        decisions.len(),
        file_path.display()
    );
    for (idx, d) in decisions.iter().enumerate() {
        println!("  {}. [{}] {}", idx + 1, d.title, d.decision);
    }

    if dry_run {
        println!("\n[DRY RUN] Decisions were not persisted to MemoryStore.");
        return Ok(());
    }

    let mem_path = resolve_memory_path(project.as_deref());
    let store = kervan_core::engine::memory::MemoryStore::load_with_path(mem_path.clone());
    let summary = kervan_core::engine::memory::process_and_upsert_deliverable_decisions(
        &content,
        &urn,
        Some(&file_path),
        &store,
    )
    .await;

    // Success glyph only for actual persistence: extraction ran but nothing
    // landed (e.g. everything skipped) is a warning, not a success.
    let persisted = summary.created + summary.updated;
    let glyph = if persisted == 0 && summary.extracted > 0 {
        "⚠️"
    } else {
        "✓"
    };
    println!(
        "\n{} Persisted {} decision(s) into memory store ({}) — {} created, {} updated, {} skipped\n",
        glyph,
        persisted,
        mem_path.display(),
        summary.created,
        summary.updated,
        summary.skipped
    );
    // The CLI's own preview extraction found decisions, but the pipeline
    // summary reports zero extracted: the only way both hold is the
    // `memory.decision_extraction.enabled = false` config gate. Explain it
    // instead of printing an unexplained "Persisted 0".
    if !decisions.is_empty() && summary.extracted == 0 {
        println!(
            "Decision extraction is disabled in memory config (memory.decision_extraction.enabled = false) — nothing was persisted."
        );
    }
    if summary.rejected + summary.failed > 0 {
        eprintln!(
            "⚠️  {} decision(s) were NOT persisted ({} rejected: content failed memory validation — review and reword them; {} failed: memory store write error — see the log above).",
            summary.rejected + summary.failed,
            summary.rejected,
            summary.failed
        );
    }
    if summary.extracted > 0 && summary.created + summary.updated == 0 && summary.failed > 0 {
        return Err(format!(
            "All {} extracted decision(s) failed to persist to the memory store at '{}'.",
            summary.failed,
            mem_path.display()
        ));
    }

    Ok(())
}

// ── Main ───────────────────────────────────────────────────────

const USAGE: &str = r#"
kervan-team — Kervan Multi-Agent Team Runner & Cockpit

USAGE:
    kervan-team <command> [args...]

COMMANDS:
    match <text>        Match natural language to DAG workflow (offline)
    repl                Interactive REPL (natural language → DAG) (offline)
    validate <file>     Validate DAG JSON and print execution plan (offline)
    dot <file>          Generate DOT graph for Graphviz (offline)
    run <file|task>     Execute team workflow via daemon (falls back to offline)
    attach <team-id>    Attach to an actively running team on daemon
    explore <urn|path>  Interactive TUI time-travel & why navigator cockpit
    decisions [list]    List architectural decisions stored in memory
    catalog <cmd>       Query and manage centralized catalog (list, inspect, get, history, why, explore, status, sync, prune, tail, fleet, extract-decisions, decisions)

FLAGS:
    -V, --version          Print version information and exit
    --step, -s             Enable wave checkpoints (step-by-step interactive mode)
    --output, -o <path>    Persist agent deliverables to a file or directory
    --if-stale             Skip execution if all target deliverables are fresh
    --stale-only           Filter catalog list to only show non-fresh items
    --dry-run, -n          Simulate pruning without deleting files
    --at <seq|ts>          Time-travel view of catalog at specific sequence number or timestamp
    --json                 Output results as formatted JSON

EXAMPLES:
    kervan-team match "帮我代码审查"
    kervan-team repl
    kervan-team validate my_workflow.json
    kervan-team dot my_workflow.json | dot -Tpng -o graph.png
    kervan-team run my_workflow.json --step
    kervan-team run my_workflow.json -o docs/report.html
    kervan-team run my_workflow.json --if-stale
    kervan-team attach team-7f1c8b3e
    kervan-team explore docs/report.html
    kervan-team decisions list [--project <slug>] [--category <cat>] [--json]
    kervan-team catalog extract-decisions docs/adr/0001-record-architecture.md [--dry-run]
    kervan-team catalog explore urn:kervan:artifact:kervan:1741829392
    kervan-team catalog list --category artifact
    kervan-team catalog list --at 42
    kervan-team catalog list --stale-only
    kervan-team catalog inspect urn:kervan:artifact:kervan:1741829392
    kervan-team catalog history urn:kervan:artifact:kervan:1741829392
    kervan-team catalog why urn:kervan:artifact:kervan:1741829392
    kervan-team catalog status docs/report.html
    kervan-team catalog fleet [--json]
    kervan-team catalog sync
    kervan-team catalog prune --keep 5
    kervan-team catalog tail [--from N] [--follow] [--limit L]
"#;

/// Prints the command table plus the unified version footer so `--help`
/// surfaces the build version exactly like `--version` does (issue #232).
fn print_usage() {
    println!("{USAGE}");
    println!("{} {}", brand::BIN_TEAM, brand::display_version());
}

#[tokio::main]
async fn main() {
    let raw_args: Vec<String> = std::env::args().collect();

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
        let prev_xdg = std::env::var("XDG_RUNTIME_DIR").ok();
        std::env::set_var("XDG_RUNTIME_DIR", temp_dir.path());

        let path = resolve_dag_path("software_audit_dag.json").unwrap();
        let res = cmd_run(&path, false, Some(temp_dir.path().to_str().unwrap()), false).await;

        if let Some(ref val) = prev_xdg {
            std::env::set_var("XDG_RUNTIME_DIR", val);
        } else {
            std::env::remove_var("XDG_RUNTIME_DIR");
        }

        assert!(res.is_ok());
    }

    #[tokio::test]
    async fn test_cmd_run_if_stale_not_skipped_when_missing() {
        let _env_guard = env_lock().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let prev_xdg = std::env::var("XDG_RUNTIME_DIR").ok();
        std::env::set_var("XDG_RUNTIME_DIR", temp_dir.path());

        let path = resolve_dag_path("software_audit_dag.json").unwrap();
        // Since leaf artifact does not exist in catalog/disk, it will run fallback and succeed
        let res = cmd_run(&path, false, Some(temp_dir.path().to_str().unwrap()), true).await;

        if let Some(ref val) = prev_xdg {
            std::env::set_var("XDG_RUNTIME_DIR", val);
        } else {
            std::env::remove_var("XDG_RUNTIME_DIR");
        }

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

        let prev_xdg = std::env::var("XDG_RUNTIME_DIR").ok();
        std::env::set_var("XDG_RUNTIME_DIR", temp_dir.path());

        // Run with if_stale=true and custom catalog_path
        let res = cmd_run_in(
            dag_file.to_str().unwrap(),
            false,
            None,
            true,
            Some(&cat_file),
        )
        .await;

        if let Some(ref val) = prev_xdg {
            std::env::set_var("XDG_RUNTIME_DIR", val);
        } else {
            std::env::remove_var("XDG_RUNTIME_DIR");
        }

        assert!(res.is_ok());

        // Test catalog status subcommand with path override
        let status_res =
            cmd_catalog_status_in(report_path.to_str().unwrap(), Some(&cat_file)).await;
        assert!(status_res.is_ok());
    }

    #[tokio::test]
    async fn test_cmd_catalog_status_not_found() {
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

    #[test]
    fn test_resolve_daemon_socket_returns_path() {
        let p = resolve_daemon_socket();
        assert!(p.is_some());
        let path = p.unwrap();
        assert!(path.to_string_lossy().contains("kervan.sock"));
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

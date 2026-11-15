//! Live daemon cockpit streaming and interactive checkpoint gates.

use std::collections::HashMap;
use std::io::Write;

use crate::engine::team::events::TeamEvent;
use crate::ipc::protocol::{JsonRpcMessage, RequestId};
use crate::ipc::server::IpcConnection;
use crate::team_cli::renderer::CockpitRenderer;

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

pub async fn handle_checkpoint(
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

pub async fn run_event_loop(
    conn: &mut IpcConnection,
    renderer: &mut CockpitRenderer,
    fallback_team_id: &str,
) -> Result<(), String> {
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

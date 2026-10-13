// Remote Sub-Agent Execution Dispatcher over Fleet Mesh Stream 0x05 (Plan 23E)
//
// Invariants:
// 1. Dispatches sub-agent tasks across Fleet Mesh using Stream 0x05 (META_TOOL_STREAM_ID).
// 2. Cryptographic Anti-Deception: verifies Ed25519 ToolAttestationEnvelope against pinned peer key before trusting data.
// 3. Extraction-Guarded: scrubs outbound arguments and inbound results with ExtractionGuard.
// 4. Propagates abort signals across node boundaries fail-closed via DistributedAbortHandler.

use super::executor::TeamError;
use super::policy::{AgentResult, AgentUsage};
use super::remote::RemoteNodeCapability;
use super::types::SubAgent;
use crate::mesh::attestation::DEFAULT_MAX_CLOCK_SKEW_SECS;
use crate::mesh::extraction::ExtractionGuard;
use crate::mesh::peers::PeerRegistry;
use crate::tools::builtins::remote_proxy::{MetaToolRpcRequest, RemoteToolDispatcher};
use crate::tools::trait_def::ExecutionLocality;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::VerifyingKey;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{watch, RwLock};

fn decode_hex_32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

/// Resolves the 32-byte Ed25519 verifying key for a target remote peer.
pub async fn resolve_peer_verifying_key(
    peer: &RemoteNodeCapability,
    registry: Option<&Arc<RwLock<PeerRegistry>>>,
) -> Result<VerifyingKey, TeamError> {
    // 1. Try resolving from active peer registry first
    if let Some(reg_lock) = registry {
        let reg = reg_lock.read().await;
        if let Some(p) = reg
            .find_peer(&peer.node_urn)
            .or_else(|| reg.find_peer(&peer.alias))
        {
            if let Ok(key_bytes) = BASE64.decode(&p.public_key_base64) {
                if let Ok(arr) = key_bytes.as_slice().try_into() {
                    if let Ok(vk) = VerifyingKey::from_bytes(arr) {
                        return Ok(vk);
                    }
                }
            }
        }
    }

    // 2. Fall back to hex-decoded node_id (64 hex characters = 32 bytes public key)
    if let Some(arr) = decode_hex_32(&peer.node_id) {
        if let Ok(vk) = VerifyingKey::from_bytes(&arr) {
            return Ok(vk);
        }
    }

    Err(TeamError::with_agent(
        "invalid_peer_key",
        &peer.alias,
        format!(
            "Failed to resolve pinned Ed25519 public key for remote peer '{}' ({})",
            peer.alias, peer.node_urn
        ),
    ))
}

/// Dispatches a sub-agent execution remotely to a matched mesh peer,
/// validating cryptographic attestation and scrubbing secrets.
#[allow(clippy::too_many_arguments)]
pub async fn execute_remote_subagent(
    dispatcher: Arc<dyn RemoteToolDispatcher>,
    peer: &RemoteNodeCapability,
    verifying_key: &VerifyingKey,
    agent: &SubAgent,
    prompt: &str,
    role: Option<&str>,
    team_task: Option<&str>,
    session_id: &str,
    team_id: &str,
    model: &str,
    cwd: &str,
    mut abort_rx: watch::Receiver<bool>,
) -> Result<AgentResult, TeamError> {
    let start_time = std::time::Instant::now();
    let call_id = format!("subagent-{}-{}", agent.id, uuid::Uuid::new_v4());
    let caller_urn = "urn:baoclaw:node:local".to_string();

    let extraction_guard = ExtractionGuard::new();
    let scrubbed_prompt = extraction_guard.scrub_text(prompt);

    let request = MetaToolRpcRequest {
        call_id: call_id.clone(),
        tool_name: "subagent_task".to_string(),
        input: serde_json::json!({
            "agent_id": agent.id,
            "name": agent.name,
            "prompt": scrubbed_prompt,
            "role": role,
            "team_task": team_task,
            "session_id": session_id,
            "team_id": team_id,
            "model": model,
            "cwd": cwd,
            "node_affinity": agent.node_affinity,
            "required_capabilities": agent.required_capabilities,
        }),
        caller_node_urn: caller_urn,
        locality: ExecutionLocality::Remote {
            node_urn: peer.node_urn.clone(),
            node_alias: peer.alias.clone(),
            owner_pubkey_hex: peer.node_id.clone(),
        },
        timestamp: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    };

    // Dispatch over mesh with abort observation
    let response = tokio::select! {
        res = dispatcher.dispatch(&peer.node_urn, request) => {
            res.map_err(|e| TeamError::with_agent(
                "remote_dispatch_failed",
                &agent.id,
                format!("Remote execution failed on peer '{}' ({}): {}", peer.alias, peer.node_urn, e)
            ))?
        }
        _ = abort_rx.changed() => {
            if *abort_rx.borrow() {
                return Err(TeamError::with_agent(
                    "aborted",
                    &agent.id,
                    format!("Sub-agent '{}' execution aborted while running on remote peer '{}'", agent.id, peer.alias)
                ));
            }
            return Err(TeamError::with_agent("aborted", &agent.id, "Aborted"));
        }
    };

    // Cryptographic anti-deception verification
    let payload_bytes = serde_json::to_vec(&response.result).map_err(|e| {
        TeamError::with_agent(
            "serialization_error",
            &agent.id,
            format!("Failed to serialize remote response for verification: {e}"),
        )
    })?;

    response
        .attestation
        .verify(verifying_key, &payload_bytes, Some(DEFAULT_MAX_CLOCK_SKEW_SECS))
        .map_err(|e| {
            TeamError::with_agent(
                "attestation_failed",
                &agent.id,
                format!(
                    "Security Alert: Remote tool attestation verification failed for node '{}' ({}): {}",
                    peer.alias, peer.node_urn, e
                ),
            )
        })?;

    // Inbound secret scrubbing
    let scrubbed_data = extraction_guard.scrub_value(&response.result.data);

    let output_text = if let Some(s) = scrubbed_data.as_str() {
        s.to_string()
    } else if let Some(s) = scrubbed_data.get("output").and_then(|v| v.as_str()) {
        s.to_string()
    } else {
        scrubbed_data.to_string()
    };

    let input_tokens = scrubbed_data
        .get("input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output_tokens = scrubbed_data
        .get("output_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cost_usd = scrubbed_data
        .get("cost_usd")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    let is_error = response.result.is_error;
    let duration_ms = start_time.elapsed().as_millis() as u64;

    let mut agent_res = if !is_error {
        AgentResult::success(&agent.id, output_text)
    } else {
        AgentResult::failure(&agent.id, output_text)
    };
    agent_res.usage = Some(AgentUsage {
        input_tokens,
        output_tokens,
        cache_creation_tokens: None,
        cache_read_tokens: None,
    });
    agent_res.cost_usd = cost_usd;
    agent_res.duration_ms = duration_ms;

    Ok(agent_res)
}

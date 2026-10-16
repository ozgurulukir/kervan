// The Stream 0x05 dispatch round trip: build the scrubbed meta-tool request,
// run it under abort observation, verify the signed attestation envelope and
// call_id binding, then map the response onto an `AgentResult` (24A feed emit
// + 24E E2 CAS return-leg hook).

use super::{emit_dispatch_failure, MAX_REMOTE_PROMPT_BYTES};
use crate::engine::team::executor::TeamError;
use crate::engine::team::policy::{AgentPolicy, AgentResult, AgentUsage};
use crate::engine::team::remote::RemoteNodeCapability;
use crate::engine::team::types::SubAgent;
use crate::mesh::attestation::DEFAULT_MAX_CLOCK_SKEW_SECS;
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use crate::mesh::extraction::ExtractionGuard;
use crate::tools::builtins::remote_proxy::{MetaToolRpcRequest, RemoteToolDispatcher};
use crate::tools::trait_def::ExecutionLocality;
use ed25519_dalek::VerifyingKey;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

/// Everything required to run one sub-agent on one remote peer.
pub struct RemoteSubagentDispatch<'a> {
    pub dispatcher: Arc<dyn RemoteToolDispatcher>,
    pub peer: &'a RemoteNodeCapability,
    pub verifying_key: &'a VerifyingKey,
    pub agent: &'a SubAgent,
    pub prompt: &'a str,
    pub role: Option<&'a str>,
    pub team_task: Option<&'a str>,
    pub session_id: &'a str,
    pub team_id: &'a str,
    pub model: &'a str,
    pub cwd: &'a str,
    pub project_slug: &'a str,
    pub isolate_worktrees: bool,
    pub policy: Option<&'a AgentPolicy>,
    pub abort_rx: watch::Receiver<bool>,
}

/// Dispatches a sub-agent execution remotely to a matched mesh peer,
/// validating cryptographic attestation and scrubbing secrets.
pub async fn execute_remote_subagent(
    params: RemoteSubagentDispatch<'_>,
) -> Result<AgentResult, TeamError> {
    let RemoteSubagentDispatch {
        dispatcher,
        peer,
        verifying_key,
        agent,
        prompt,
        role,
        team_task,
        session_id,
        team_id,
        model,
        cwd,
        project_slug,
        isolate_worktrees,
        policy,
        mut abort_rx,
    } = params;

    let start_time = std::time::Instant::now();
    let call_id = format!("subagent-{}-{}", agent.id, uuid::Uuid::new_v4());
    let caller_urn = "urn:baoclaw:node:local".to_string();

    let extraction_guard = ExtractionGuard::new();
    let scrubbed_prompt = extraction_guard.scrub_text(prompt);
    let scrubbed_role = role.map(|r| extraction_guard.scrub_text(r));

    if scrubbed_prompt.len() > MAX_REMOTE_PROMPT_BYTES {
        return Err(TeamError::with_agent(
            "prompt_too_large",
            &agent.id,
            format!(
                "Remote sub-agent '{}' scrubbed prompt exceeds maximum allowable size ({} bytes > {} bytes cap); refusing dispatch to prevent truncation",
                agent.id,
                scrubbed_prompt.len(),
                MAX_REMOTE_PROMPT_BYTES
            ),
        ));
    }
    let scrubbed_team_task = team_task.map(|t| extraction_guard.scrub_text(t));

    let request = MetaToolRpcRequest {
        call_id: call_id.clone(),
        tool_name: "subagent_task".to_string(),
        input: serde_json::json!({
            "agent_id": agent.id,
            "name": agent.name,
            "prompt": scrubbed_prompt,
            "team_task": scrubbed_team_task,
            "role": scrubbed_role,
            "session_id": session_id,
            "team_id": team_id,
            "model": model,
            // Informational only: the executing node never runs in this path.
            "cwd": cwd,
            "project_slug": project_slug,
            "isolate_worktrees": isolate_worktrees,
            "max_turns": policy.map(|p| p.max_turns),
            "max_cost_usd": policy.and_then(|p| p.max_cost_usd),
            "max_tokens": policy.and_then(|p| p.max_tokens),
            "timeout_secs": policy.map(|p| p.timeout_secs),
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

    // Dispatch over mesh with abort observation. The abort branch drops the
    // in-flight dispatch future and propagates the cancellation to the
    // executing peer over Stream 0x07 (best effort, bounded wait).
    let response = tokio::select! {
        res = dispatcher.dispatch(&peer.node_urn, request) => {
            res.map_err(|e| {
                // 24E E1: make the miss loud on the `dispatch.remote` feed (ok=false +
                // reason) before the mapped TeamError propagates. Dispatches that fail
                // mid-flight previously vanished without a fleet-visible trace.
                emit_dispatch_failure(
                    peer,
                    &agent.id,
                    &format!(
                        "Remote execution failed on peer '{}' ({}): {}",
                        peer.alias, peer.node_urn, e
                    ),
                );
                TeamError::with_agent(
                    "remote_dispatch_failed",
                    &agent.id,
                    format!("Remote execution failed on peer '{}' ({}): {}", peer.alias, peer.node_urn, e)
                )
            })?
        }
        _ = abort_rx.changed() => {
            if *abort_rx.borrow() {
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    dispatcher.cancel(&peer.node_urn, &call_id),
                )
                .await
                .ok();
                return Err(TeamError::with_agent(
                    "aborted",
                    &agent.id,
                    format!("Sub-agent '{}' execution aborted while running on remote peer '{}'; cancellation forwarded", agent.id, peer.alias)
                ));
            }
            return Err(TeamError::with_agent("aborted", &agent.id, "Aborted"));
        }
    };

    // Request/response correlation: a stale or replayed response belonging to a
    // different call must never be accepted, even when correctly signed.
    if response.call_id != call_id {
        return Err(TeamError::with_agent(
            "attestation_failed",
            &agent.id,
            format!(
                "Security Alert: response call_id mismatch from node '{}' ({}): expected '{}', got '{}'",
                peer.alias, peer.node_urn, call_id, response.call_id
            ),
        ));
    }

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
    emit_global(
        FeedEvent::new(EventKind::DispatchRemote)
            .node(peer.node_urn.as_str())
            .extra("alias", serde_json::json!(peer.alias))
            .extra("ok", serde_json::json!(!is_error))
            .extra("cost_usd", serde_json::json!(cost_usd))
            .extra("duration_ms", serde_json::json!(duration_ms)),
    );

    // 24E E2 CAS return leg: materialize advertised CAS deliverables into the
    // caller workspace. Dormant until workers publish `deliverables` (they
    // inline text output today) — needs_cas_return is false for the current
    // response shape, so this is a zero-cost guard.
    if super::cas_return::needs_cas_return(&scrubbed_data) {
        super::cas_return::run_cas_return_leg(
            dispatcher.as_ref(),
            peer,
            &agent.id,
            &scrubbed_data,
            cwd,
        )
        .await;
    }

    Ok(agent_res)
}

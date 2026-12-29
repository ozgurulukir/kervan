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
use std::path::Path;
use std::sync::Arc;
use tokio::sync::watch;

/// Pure payload for the dispatcher-side `dispatch.remote` usage line (#161
/// item 4): same extra key names as the executor's per-agent usage extras
/// (`usage_extras_json`) so the web telemetry panel can render both burn
/// kinds uniformly. Pure so the field contract stays pinned without a live
/// feed.
fn dispatch_remote_event(
    peer: &RemoteNodeCapability,
    ok: bool,
    tokens_in: u64,
    tokens_out: u64,
    cost_usd: f64,
    duration_ms: u64,
    isolate_worktrees: bool,
) -> FeedEvent {
    let mut event = FeedEvent::new(EventKind::DispatchRemote)
        .node(peer.node_urn.as_str())
        .extra("alias", serde_json::json!(peer.alias))
        .extra("ok", serde_json::json!(ok))
        .extra("tokens_in", serde_json::json!(tokens_in))
        .extra("tokens_out", serde_json::json!(tokens_out))
        .extra("cost_usd", serde_json::json!(cost_usd))
        .extra("duration_ms", serde_json::json!(duration_ms));
    if !isolate_worktrees {
        // #1442: make the empty-sandbox contract visible in the fleet feed.
        event = event.extra("sandbox", serde_json::json!("empty_ephemeral"));
    }
    event
}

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
    /// Caller's worktree base ref, sent so the peer branches from the same
    /// commit and can emit a patch that applies to the caller's checkout.
    pub base_ref: Option<&'a str>,
    /// Caller's target branch for the harvest merge (informational on peer).
    pub target_branch: Option<&'a str>,
    pub policy: Option<&'a AgentPolicy>,
    /// Caller-declared deliverable paths (relative); the worker publishes them
    /// into its CAS store and returns the {path, urn, sha256} manifest inside
    /// the attested response (issue #180). An empty list publishes nothing.
    pub deliverables: Vec<String>,
    /// Node-local catalog sink for the CAS return leg's land-time
    /// registration (ADR #180 Phase 1). `None` skips registration.
    pub catalog: Option<Arc<crate::engine::catalog::CatalogStore>>,
    /// Originating workspace trust scope resolved by the caller's per-spawn
    /// gate (#1394); carried on the wire so the executing node enforces the
    /// same read-only boundary on its worker bridge.
    pub trust_scope: crate::engine::trust::TrustScopeStatus,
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
        base_ref,
        target_branch,
        policy,
        deliverables,
        catalog,
        trust_scope,
        mut abort_rx,
    } = params;

    let start_time = std::time::Instant::now();
    let call_id = format!("subagent-{}-{}", agent.id, uuid::Uuid::new_v4());
    // Stamp the dispatching node's real authenticated URN so the executing
    // peer can corroborate it against its pinned Noise peer record (#1393).
    let caller_urn = dispatcher.local_node_urn();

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
            "base_ref": base_ref,
            "target_branch": target_branch,
            "max_turns": policy.map(|p| p.max_turns),
            "max_cost_usd": policy.and_then(|p| p.max_cost_usd),
            "max_tokens": policy.and_then(|p| p.max_tokens),
            "timeout_secs": policy.map(|p| p.timeout_secs),
            "allowed_tools": policy.map(|p| &p.allowed_tools),
            "denied_tools": policy.map(|p| &p.denied_tools),
            "node_affinity": agent.node_affinity,
            "required_capabilities": agent.required_capabilities,
            "deliverables": deliverables,
            "trust_scope": trust_scope.as_wire_str(),
        }),
        caller_node_urn: caller_urn,
        locality: ExecutionLocality::Remote {
            node_urn: peer.node_urn.clone(),
            node_alias: peer.alias.clone(),
            owner_pubkey_hex: peer.node_id.clone(),
        },
        timestamp: crate::utils::time::now_secs(),
    };

    // Check if already aborted before dispatching to the remote peer.
    if *abort_rx.borrow_and_update() {
        return Err(TeamError::with_agent(
            "aborted",
            &agent.id,
            format!(
                "Sub-agent '{}' execution aborted before remote dispatch to peer '{}'",
                agent.id, peer.alias
            ),
        ));
    }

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
        _ = async {
            loop {
                match abort_rx.changed().await {
                    Ok(()) => {
                        if *abort_rx.borrow_and_update() {
                            break;
                        }
                    }
                    Err(_) => std::future::pending::<()>().await,
                }
            }
        } => {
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
        .verify(
            verifying_key,
            &payload_bytes,
            &peer.node_urn,
            Some(DEFAULT_MAX_CLOCK_SKEW_SECS),
        )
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

    // #1442: harvest the peer's worktree patch into a local worktree so the
    // normal merge/conflict path handles it (or fail loudly).
    apply_worktree_return(
        agent,
        cwd,
        team_id,
        base_ref,
        isolate_worktrees,
        peer,
        &scrubbed_data,
        &response.result.data,
        &mut agent_res,
    )
    .await;

    // Emit the usage line after harvest: on a return-leg failure
    // `fail_worktree_return` already emitted the detailed `ok=false` event, so
    // do not contradict it with an earlier `ok=true` line (review L2).
    if is_error || agent_res.success {
        emit_global(dispatch_remote_event(
            peer,
            agent_res.success,
            input_tokens,
            output_tokens,
            cost_usd,
            duration_ms,
            isolate_worktrees,
        ));
    }

    // 24E E2 CAS return leg: materialize the `deliverables` manifest the
    // worker published into the attested response (see `mesh::cas_publish`)
    // into the caller workspace. Responses without a manifest parse as empty,
    // so the leg stays a zero-cost guard.
    if super::cas_return::needs_cas_return(&scrubbed_data) {
        super::cas_return::run_cas_return_leg(
            dispatcher.as_ref(),
            peer,
            &agent.id,
            &scrubbed_data,
            cwd,
            team_id,
            catalog.as_deref(),
        )
        .await;
    }

    Ok(agent_res)
}

/// #1442: propagate the peer's `execution_dir` / `worktree_branch`, apply any
/// returned worktree patch into a caller-local worktree for the existing
/// harvest/merge path, and make the non-isolated empty-sandbox contract visible
/// in the result metadata and the `dispatch.remote` feed event.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_worktree_return(
    agent: &SubAgent,
    cwd: &str,
    team_id: &str,
    base_ref: Option<&str>,
    isolate_worktrees: bool,
    peer: &RemoteNodeCapability,
    data: &serde_json::Value,
    raw_data: &serde_json::Value,
    agent_res: &mut AgentResult,
) {
    let wt = super::worktree_return::parse_worktree_response(data);
    if let Some(ref dir) = wt.execution_dir {
        agent_res
            .metadata
            .insert("remote_execution_dir".to_string(), serde_json::json!(dir));
    }
    if let Some(ref branch) = wt.worktree_branch {
        agent_res.metadata.insert(
            "remote_worktree_branch".to_string(),
            serde_json::json!(branch),
        );
    }

    if !isolate_worktrees {
        agent_res.metadata.insert(
            "remote_sandbox".to_string(),
            serde_json::json!("empty_ephemeral"),
        );
        let notice = format!(
            "[remote sandbox] Agent ran in an empty ephemeral directory on peer '{}' with no checkout of the caller's project; ordinary workspace edits are not returned (use declared deliverables or isolate_worktrees).",
            peer.alias
        );
        agent_res.metadata.insert(
            "remote_sandbox_notice".to_string(),
            serde_json::json!(notice),
        );
        return;
    }

    if !agent_res.success {
        if let Some(ref reason) = wt.retained_reason {
            let err = agent_res.error.get_or_insert_default();
            if !err.is_empty() {
                err.push(' ');
            }
            err.push_str(reason);
        }
        return;
    }

    // The patch is base64-framed so DLP never rewrites raw diff bytes. If a
    // scrubber did alter the encoded field (e.g. an exact config secret
    // matching a base64 substring), refuse to apply corrupted bytes loudly.
    if raw_data.get("worktree_patch") != data.get("worktree_patch") {
        let reason = format!(
            "DLP redacted the encoded worktree patch (execution_dir: {:?}, branch: {:?}); refusing to apply corrupted bytes. Peer worktree retained reason: {:?}",
            wt.execution_dir, wt.worktree_branch, wt.retained_reason
        );
        fail_worktree_return(agent_res, peer, &agent.id, &reason, None);
        return;
    }
    if let Some(decode_err) = wt.patch_error {
        let reason = format!(
            "{decode_err} (execution_dir: {:?}, branch: {:?}); peer worktree retained reason: {:?}",
            wt.execution_dir, wt.worktree_branch, wt.retained_reason
        );
        fail_worktree_return(agent_res, peer, &agent.id, &reason, None);
        return;
    }

    // A successful isolated response MUST carry the patch contract key (empty
    // string = clean worktree with no changes). A missing key means a legacy or
    // broken peer: never report success while its work may be stranded.
    if data
        .get("worktree_patch")
        .and_then(|v| v.as_str())
        .is_none()
    {
        let reason = wt.retained_reason.unwrap_or_else(|| {
            format!(
                "peer did not return a worktree patch (execution_dir: {:?}, branch: {:?})",
                wt.execution_dir, wt.worktree_branch
            )
        });
        fail_worktree_return(agent_res, peer, &agent.id, &reason, None);
        return;
    }
    let response_for_apply = super::worktree_return::RemoteWorktreeResponse {
        retained_reason: wt.retained_reason.clone(),
        ..wt
    };
    let (local_wt, apply_err) = super::worktree_return::materialize_returned_worktree(
        Path::new(cwd),
        team_id,
        &agent.id,
        base_ref,
        &response_for_apply,
    )
    .await;
    if let Some(ref local) = local_wt {
        // The executor's `apply_agent_outcome` commits these stamped paths and
        // `merge_one_agent_worktree` merges/conflicts/cleans them up.
        agent_res.metadata.insert(
            "worktree_path".to_string(),
            serde_json::json!(local.path.to_string_lossy()),
        );
        agent_res.metadata.insert(
            "worktree_branch".to_string(),
            serde_json::json!(local.branch),
        );
    }
    if let Some(err) = apply_err {
        fail_worktree_return(agent_res, peer, &agent.id, &err, local_wt.as_ref());
    } else if let Some(reason) = wt.retained_reason {
        // Work was returned, but the peer could not clean up its own worktree.
        // Keep the success while surfacing the retained path loudly.
        if let Some(ref mut text) = agent_res.text {
            text.push_str(&format!("\n[remote worktree retained on peer] {reason}"));
        }
    }
}

fn fail_worktree_return(
    agent_res: &mut AgentResult,
    peer: &RemoteNodeCapability,
    agent_id: &str,
    reason: &str,
    local_wt: Option<&super::worktree_return::ReturnedWorktree>,
) {
    if let Some(wt) = local_wt {
        agent_res
            .metadata
            .insert("worktree_path".to_string(), serde_json::json!(wt.path));
        agent_res
            .metadata
            .insert("worktree_branch".to_string(), serde_json::json!(wt.branch));
    }
    let msg = format!(
        "Failed to harvest isolated remote worktree for agent '{agent_id}' from peer '{}' ({}): {reason}",
        peer.alias, peer.node_urn
    );
    agent_res.success = false;
    agent_res.text = None;
    agent_res.error = Some(msg.clone());
    emit_global(
        FeedEvent::new(EventKind::DispatchRemote)
            .node(peer.node_urn.as_str())
            .agent(peer.alias.clone())
            .extra("ok", serde_json::json!(false))
            .extra("agent_id", serde_json::json!(agent_id))
            .extra("reason", serde_json::json!(msg)),
    );
}

#[cfg(test)]
mod trust_scope_tests;

#[cfg(test)]
mod tests {
    use super::super::test_cap;
    use super::*;
    use crate::mesh::identity::NodeIdentity;
    use crate::mesh::ToolAttestationEnvelope;
    use crate::tools::builtins::remote_proxy::MetaToolRpcResponse;
    use crate::tools::trait_def::{ToolError, ToolResult};
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine;

    /// Like [`test_cap`], but the capability's URN names the signing identity:
    /// attestation verification binds `executing_node_urn` to the expected
    /// peer URN (issue #413), so the mock dispatcher's envelope must carry it.
    fn cap_for(identity: &NodeIdentity) -> RemoteNodeCapability {
        RemoteNodeCapability::new(
            &identity.node_id,
            identity.node_urn.clone(),
            "laptop",
            vec![],
        )
        .with_allowed_projects(vec!["proj-x".to_string()])
    }

    #[test]
    fn dispatch_remote_event_carries_usage_keys_matching_executor_extras() {
        // #161 item 4: the dispatcher-side burn line must use the same extra
        // key names as the executor's per-agent usage extras so the web
        // telemetry panel can render both kinds uniformly.
        let peer = test_cap();
        let event = dispatch_remote_event(&peer, true, 120, 80, 0.5, 1_400, false);
        assert_eq!(event.kind, EventKind::DispatchRemote);
        let extras: serde_json::Value = event
            .extra
            .iter()
            .cloned()
            .collect::<serde_json::Map<String, serde_json::Value>>()
            .into();
        assert_eq!(extras["ok"], true);
        assert_eq!(extras["tokens_in"], 120);
        assert_eq!(extras["tokens_out"], 80);
        assert_eq!(extras["cost_usd"], serde_json::json!(0.5));
        assert_eq!(extras["duration_ms"], 1_400);
        assert_eq!(extras["alias"], serde_json::json!(peer.alias));
    }

    /// Dispatcher that answers with a correctly signed success envelope
    /// carrying usage numbers (the data the `dispatch.remote` extras emit).
    struct SignedUsageDispatcher {
        identity: NodeIdentity,
        data: serde_json::Value,
    }

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for SignedUsageDispatcher {
        fn local_node_urn(&self) -> String {
            "urn:kervan:node:dispatch-origin".to_string()
        }

        async fn dispatch(
            &self,
            _target_node_urn: &str,
            request: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            let result = ToolResult {
                data: self.data.clone(),
                is_error: false,
            };
            let payload = serde_json::to_vec(&result).unwrap();
            let attestation =
                ToolAttestationEnvelope::sign(&request.call_id, &self.identity, &payload).unwrap();
            Ok(MetaToolRpcResponse {
                call_id: request.call_id,
                result,
                attestation,
            })
        }
    }

    #[tokio::test]
    async fn execute_remote_subagent_maps_usage_into_result_feeding_the_extras() {
        let identity = NodeIdentity::generate(Some("burn-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher: Arc<dyn RemoteToolDispatcher> = Arc::new(SignedUsageDispatcher {
            identity,
            data: serde_json::json!({
                "output": "remote ok",
                "input_tokens": 120,
                "output_tokens": 80,
                "cost_usd": 0.5,
            }),
        });
        let agent = SubAgent::new("r1", "burn tokens remotely");
        let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);

        let result = execute_remote_subagent(RemoteSubagentDispatch {
            dispatcher: Arc::clone(&dispatcher),
            peer: &peer,
            verifying_key: &verifying_key,
            agent: &agent,
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "t",
            model: "m",
            cwd: ".",
            project_slug: "proj",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        })
        .await
        .expect("signed round trip");

        assert!(result.success);
        // These parsed numbers are exactly what dispatch_remote_event emits
        // as tokens_in/tokens_out/cost_usd (pinned separately above).
        let usage = result.usage.expect("usage");
        assert_eq!(usage.total(), 200);
        assert!((result.cost_usd - 0.5).abs() < 1e-9);
    }

    /// Issue #180: the team-executor plumbing must carry the agent's declared
    /// `deliverables` into the `subagent_task` request input — the worker-side
    /// publication contract (`mesh::cas_publish::requested_deliverables`)
    /// reads exactly that field.
    #[tokio::test]
    async fn execute_remote_subagent_forwards_agent_deliverables_in_request_input() {
        struct CapturingDispatcher {
            identity: NodeIdentity,
            captured: std::sync::Mutex<Option<serde_json::Value>>,
        }

        #[async_trait::async_trait]
        impl RemoteToolDispatcher for CapturingDispatcher {
            fn local_node_urn(&self) -> String {
                "urn:kervan:node:dispatch-origin".to_string()
            }

            async fn dispatch(
                &self,
                _target_node_urn: &str,
                request: MetaToolRpcRequest,
            ) -> Result<MetaToolRpcResponse, ToolError> {
                *self.captured.lock().expect("capture lock") = Some(request.input);
                let result = ToolResult {
                    data: serde_json::json!({ "output": "ok" }),
                    is_error: false,
                };
                let payload = serde_json::to_vec(&result).unwrap();
                let attestation =
                    ToolAttestationEnvelope::sign(&request.call_id, &self.identity, &payload)
                        .unwrap();
                Ok(MetaToolRpcResponse {
                    call_id: request.call_id,
                    result,
                    attestation,
                })
            }

            async fn cancel(&self, _target_node_urn: &str, _call_id: &str) {}
        }

        let identity = NodeIdentity::generate(Some("plumb-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let captured = Arc::new(CapturingDispatcher {
            identity,
            captured: std::sync::Mutex::new(None),
        });
        let mut agent = SubAgent::new("d1", "declare deliverables");
        agent.deliverables = vec!["out/report.md".to_string(), "build/bin".to_string()];
        let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);

        execute_remote_subagent(RemoteSubagentDispatch {
            dispatcher: Arc::clone(&captured) as Arc<dyn RemoteToolDispatcher>,
            peer: &peer,
            verifying_key: &verifying_key,
            agent: &agent,
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "t",
            model: "m",
            cwd: ".",
            project_slug: "proj",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: agent.deliverables.clone(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        })
        .await
        .expect("signed round trip");

        let input = captured
            .captured
            .lock()
            .expect("capture lock")
            .clone()
            .expect("request captured");
        assert_eq!(
            input["deliverables"],
            serde_json::json!(["out/report.md", "build/bin"])
        );

        // The no-deliverables default keeps the field present but empty: the
        // worker contract treats an empty list as no publication.
        let (_tx, abort_rx) = tokio::sync::watch::channel(false);
        execute_remote_subagent(RemoteSubagentDispatch {
            dispatcher: Arc::clone(&captured) as Arc<dyn RemoteToolDispatcher>,
            peer: &peer,
            verifying_key: &verifying_key,
            agent: &SubAgent::new("d2", "no deliverables"),
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "t",
            model: "m",
            cwd: ".",
            project_slug: "proj",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        })
        .await
        .expect("signed round trip");
        let input = captured
            .captured
            .lock()
            .expect("capture lock")
            .clone()
            .expect("request captured");
        assert_eq!(input["deliverables"], serde_json::json!([]));

        // Exact wire-shape pin (#958): the `subagent_task` input object
        // is a cross-node contract — a renamed/added/dropped key must
        // fail here, not silently at the peer. Keep in lockstep with
        // the `json!` payload in `execute_remote_subagent`.
        let keys: std::collections::BTreeSet<&str> = input
            .as_object()
            .expect("captured input is an object")
            .keys()
            .map(String::as_str)
            .collect();
        let expected: std::collections::BTreeSet<&str> = [
            "agent_id",
            "allowed_tools",
            "base_ref",
            "cwd",
            "deliverables",
            "denied_tools",
            "isolate_worktrees",
            "max_cost_usd",
            "max_tokens",
            "max_turns",
            "model",
            "name",
            "node_affinity",
            "project_slug",
            "prompt",
            "required_capabilities",
            "role",
            "session_id",
            "target_branch",
            "team_id",
            "team_task",
            "timeout_secs",
            "trust_scope",
        ]
        .into_iter()
        .collect();
        assert_eq!(keys, expected, "subagent_task wire keys must match exactly");
    }

    #[tokio::test]
    async fn execute_remote_subagent_forwards_policy_tool_lists() {
        struct CapturingDispatcher {
            identity: NodeIdentity,
            captured: std::sync::Mutex<Option<serde_json::Value>>,
        }

        #[async_trait::async_trait]
        impl RemoteToolDispatcher for CapturingDispatcher {
            fn local_node_urn(&self) -> String {
                "urn:kervan:node:dispatch-origin".to_string()
            }

            async fn dispatch(
                &self,
                _target_node_urn: &str,
                request: MetaToolRpcRequest,
            ) -> Result<MetaToolRpcResponse, ToolError> {
                *self.captured.lock().expect("capture lock") = Some(request.input);
                let result = ToolResult {
                    data: serde_json::json!({ "output": "ok" }),
                    is_error: false,
                };
                let payload = serde_json::to_vec(&result).unwrap();
                let attestation =
                    ToolAttestationEnvelope::sign(&request.call_id, &self.identity, &payload)
                        .unwrap();
                Ok(MetaToolRpcResponse {
                    call_id: request.call_id,
                    result,
                    attestation,
                })
            }
        }

        let identity = NodeIdentity::generate(Some("policy-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let captured = Arc::new(CapturingDispatcher {
            identity,
            captured: std::sync::Mutex::new(None),
        });
        let agent = SubAgent::new("p1", "policy test");
        let mut policy =
            AgentPolicy::from_team_policy(&crate::engine::team::policy::TeamPolicy::default());
        policy.allowed_tools.insert("FileRead".to_string());
        policy.denied_tools.insert("Shell".to_string());
        let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);

        execute_remote_subagent(RemoteSubagentDispatch {
            dispatcher: Arc::clone(&captured) as Arc<dyn RemoteToolDispatcher>,
            peer: &peer,
            verifying_key: &verifying_key,
            agent: &agent,
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "t",
            model: "m",
            cwd: ".",
            project_slug: "proj",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: Some(&policy),
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        })
        .await
        .expect("signed round trip");

        let input = captured
            .captured
            .lock()
            .expect("capture lock")
            .clone()
            .expect("request captured");
        assert_eq!(input["allowed_tools"], serde_json::json!(["FileRead"]));
        assert_eq!(input["denied_tools"], serde_json::json!(["Shell"]));
    }

    #[tokio::test]
    async fn execute_remote_subagent_aborts_immediately_when_already_aborted() {
        let identity = NodeIdentity::generate(Some("abort-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher: Arc<dyn RemoteToolDispatcher> = Arc::new(SignedUsageDispatcher {
            identity,
            data: serde_json::json!({ "output": "should not run" }),
        });
        let agent = SubAgent::new("a1", "pre-aborted");
        let (_abort_tx, abort_rx) = tokio::sync::watch::channel(true);

        let err = execute_remote_subagent(RemoteSubagentDispatch {
            dispatcher,
            peer: &peer,
            verifying_key: &verifying_key,
            agent: &agent,
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "t",
            model: "m",
            cwd: ".",
            project_slug: "proj",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        })
        .await
        .expect_err("already-aborted channel must fail immediately");
        assert_eq!(err.code, "aborted");
    }

    #[tokio::test]
    async fn execute_remote_subagent_ignores_dropped_abort_sender() {
        let identity = NodeIdentity::generate(Some("drop-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher: Arc<dyn RemoteToolDispatcher> = Arc::new(SignedUsageDispatcher {
            identity,
            data: serde_json::json!({ "output": "healthy ok" }),
        });
        let agent = SubAgent::new("a2", "dropped sender");
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        drop(abort_tx);

        let res = execute_remote_subagent(RemoteSubagentDispatch {
            dispatcher,
            peer: &peer,
            verifying_key: &verifying_key,
            agent: &agent,
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "t",
            model: "m",
            cwd: ".",
            project_slug: "proj",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        })
        .await
        .expect("dropped abort sender must not spuriously abort");
        assert!(res.success);
        assert_eq!(res.text.as_deref(), Some("healthy ok"));
    }

    /// Captures the full outbound request to assert the stamped origin URN.
    struct OriginCapturingDispatcher {
        worker_identity: NodeIdentity,
        local_urn: String,
        captured: std::sync::Mutex<Option<MetaToolRpcRequest>>,
    }

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for OriginCapturingDispatcher {
        fn local_node_urn(&self) -> String {
            self.local_urn.clone()
        }

        async fn dispatch(
            &self,
            _target_node_urn: &str,
            request: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            *self.captured.lock().expect("capture lock") = Some(request.clone());
            let result = ToolResult {
                data: serde_json::json!({ "output": "ok" }),
                is_error: false,
            };
            let payload = serde_json::to_vec(&result).unwrap();
            let attestation =
                ToolAttestationEnvelope::sign(&request.call_id, &self.worker_identity, &payload)
                    .unwrap();
            Ok(MetaToolRpcResponse {
                call_id: request.call_id,
                result,
                attestation,
            })
        }
    }

    #[tokio::test]
    async fn execute_remote_subagent_stamps_dispatcher_origin_urn() {
        let worker_identity = NodeIdentity::generate(Some("worker-node".to_string()));
        let verifying_key = worker_identity.verifying_key().expect("verifying key");
        let peer = cap_for(&worker_identity);
        let local_urn = NodeIdentity::generate(Some("dispatch-origin".to_string())).node_urn;
        let dispatcher = Arc::new(OriginCapturingDispatcher {
            worker_identity,
            local_urn: local_urn.clone(),
            captured: std::sync::Mutex::new(None),
        });
        let agent = SubAgent::new("a-origin", "origin stamp");
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);

        let res = execute_remote_subagent(RemoteSubagentDispatch {
            dispatcher: dispatcher.clone(),
            peer: &peer,
            verifying_key: &verifying_key,
            agent: &agent,
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "t",
            model: "m",
            cwd: ".",
            project_slug: "proj",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        })
        .await
        .expect("dispatch succeeds");
        assert!(res.success);
        drop(abort_tx);

        let captured = dispatcher
            .captured
            .lock()
            .expect("capture lock")
            .as_ref()
            .expect("request captured")
            .clone();
        assert_eq!(
            captured.caller_node_urn, local_urn,
            "team dispatch must stamp the real originating URN (#1393)"
        );
        assert_ne!(captured.caller_node_urn, "urn:kervan:node:local");
    }

    // ── #1442: isolated remote worktree return contract ───────────────────

    async fn git_ok(args: &[&str], cwd: &std::path::Path) -> String {
        let out = crate::utils::command::run_command_async("git", args, Some(cwd))
            .await
            .expect("git available");
        assert!(out.success(), "git {}: {}", args.join(" "), out.stderr);
        out.stdout
    }

    async fn init_caller_repo(root: &std::path::Path) -> String {
        git_ok(&["init", "-q", "-b", "main"], root).await;
        std::fs::write(root.join("f.txt"), "base\n").unwrap();
        git_ok(&["add", "-A"], root).await;
        git_ok(
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@local",
                "commit",
                "-qm",
                "init",
            ],
            root,
        )
        .await;
        git_ok(&["rev-parse", "HEAD"], root)
            .await
            .trim()
            .to_string()
    }

    /// Signed dispatcher that captures the request and echoes a fixed result.
    struct WorktreeReturnDispatcher {
        identity: NodeIdentity,
        data: serde_json::Value,
        captured: std::sync::Mutex<Option<serde_json::Value>>,
    }

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for WorktreeReturnDispatcher {
        fn local_node_urn(&self) -> String {
            "urn:kervan:node:dispatch-origin".to_string()
        }

        async fn dispatch(
            &self,
            _target_node_urn: &str,
            request: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            *self.captured.lock().expect("capture lock") = Some(request.input.clone());
            let result = ToolResult {
                data: self.data.clone(),
                is_error: false,
            };
            let payload = serde_json::to_vec(&result).unwrap();
            let attestation =
                ToolAttestationEnvelope::sign(&request.call_id, &self.identity, &payload).unwrap();
            Ok(MetaToolRpcResponse {
                call_id: request.call_id,
                result,
                attestation,
            })
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn isolated_dispatch<'a>(
        dispatcher: &'a Arc<WorktreeReturnDispatcher>,
        peer: &'a RemoteNodeCapability,
        verifying_key: &'a VerifyingKey,
        agent: &'a SubAgent,
        cwd: &'a str,
        base_ref: Option<&'a str>,
        target_branch: Option<&'a str>,
        abort_rx: watch::Receiver<bool>,
    ) -> RemoteSubagentDispatch<'a> {
        RemoteSubagentDispatch {
            dispatcher: dispatcher.clone(),
            peer,
            verifying_key,
            agent,
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "team-iso",
            model: "m",
            cwd,
            project_slug: "proj",
            isolate_worktrees: true,
            base_ref,
            target_branch,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        }
    }

    #[tokio::test]
    async fn execute_remote_subagent_forwards_base_ref_and_target_branch_on_wire() {
        let identity = NodeIdentity::generate(Some("ref-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher = Arc::new(WorktreeReturnDispatcher {
            identity,
            data: serde_json::json!({ "output": "ok", "worktree_patch": "" }),
            captured: std::sync::Mutex::new(None),
        });
        let agent = SubAgent::new("r-ref", "wire refs");
        let (_tx, abort_rx) = watch::channel(false);
        execute_remote_subagent(isolated_dispatch(
            &dispatcher,
            &peer,
            &verifying_key,
            &agent,
            ".",
            Some("feature/base"),
            Some("main"),
            abort_rx,
        ))
        .await
        .expect("signed round trip");
        let input = dispatcher.captured.lock().unwrap().clone().unwrap();
        assert_eq!(input["base_ref"], "feature/base");
        assert_eq!(input["target_branch"], "main");
        assert_eq!(input["isolate_worktrees"], true);
    }

    #[tokio::test]
    async fn execute_remote_subagent_isolated_harvests_patch_and_stamps_local_worktree() {
        let tmp = tempfile::TempDir::new().unwrap();
        init_caller_repo(tmp.path()).await;
        // Build a real peer patch: clone, edit, commit, diff.
        let peer_clone = tempfile::TempDir::new().unwrap();
        let clone_path = peer_clone.path().join("clone");
        git_ok(
            &[
                "clone",
                "-q",
                &tmp.path().to_string_lossy(),
                &clone_path.to_string_lossy(),
            ],
            tmp.path(),
        )
        .await;
        std::fs::write(clone_path.join("peer.txt"), "peer edit\n").unwrap();
        git_ok(&["add", "-A"], &clone_path).await;
        git_ok(
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@local",
                "commit",
                "-qm",
                "peer edit",
            ],
            &clone_path,
        )
        .await;
        let patch = git_ok(&["diff", "--binary", "HEAD~1", "HEAD"], &clone_path).await;

        let identity = NodeIdentity::generate(Some("harvest-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher = Arc::new(WorktreeReturnDispatcher {
            identity,
            data: serde_json::json!({
                "output": "remote agent done",
                "execution_dir": "/peer/worktrees/remote-r1",
                "worktree_branch": "kervan/worktree/peer-r1",
                "worktree_patch": BASE64.encode(&patch),
            }),
            captured: std::sync::Mutex::new(None),
        });
        let agent = SubAgent::new("r1", "harvest");
        let (_tx, abort_rx) = watch::channel(false);
        let result = execute_remote_subagent(isolated_dispatch(
            &dispatcher,
            &peer,
            &verifying_key,
            &agent,
            &tmp.path().to_string_lossy(),
            Some("main"),
            Some("main"),
            abort_rx,
        ))
        .await
        .expect("signed round trip");

        assert!(result.success, "unexpected failure: {:?}", result.error);
        assert_eq!(
            result.metadata["remote_execution_dir"],
            "/peer/worktrees/remote-r1"
        );
        assert_eq!(
            result.metadata["remote_worktree_branch"],
            "kervan/worktree/peer-r1"
        );
        let local_wt = std::path::PathBuf::from(
            result.metadata["worktree_path"]
                .as_str()
                .expect("local worktree stamped"),
        );
        assert!(result.metadata["worktree_branch"].is_string());
        assert_eq!(
            std::fs::read_to_string(local_wt.join("peer.txt")).unwrap(),
            "peer edit\n"
        );
    }

    /// #1442 review M1: a diff whose content looks like a credential must
    /// survive the peer-side, wire-level and caller-side DLP passes so
    /// `git apply` can still reconstruct the peer's exact bytes.
    #[tokio::test]
    async fn execute_remote_subagent_isolated_patch_survives_dlp_scrubbing() {
        let tmp = tempfile::TempDir::new().unwrap();
        init_caller_repo(tmp.path()).await;
        let peer_clone = tempfile::TempDir::new().unwrap();
        let clone_path = peer_clone.path().join("clone");
        git_ok(
            &[
                "clone",
                "-q",
                &tmp.path().to_string_lossy(),
                &clone_path.to_string_lossy(),
            ],
            tmp.path(),
        )
        .await;
        let secret_line = "password = 'hunter2-secret'\n";
        std::fs::write(clone_path.join("config.txt"), secret_line).unwrap();
        git_ok(&["add", "-A"], &clone_path).await;
        git_ok(
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@local",
                "commit",
                "-qm",
                "peer config",
            ],
            &clone_path,
        )
        .await;
        let patch = git_ok(&["diff", "--binary", "HEAD~1", "HEAD"], &clone_path).await;
        assert!(
            patch.contains("hunter2-secret"),
            "fixture must contain a credential-shaped line"
        );

        // Mirror mesh/worker.rs:324: the peer scrubs outbound result data
        // before attestation; the wire scrubber then sees the serialized frame.
        let mut peer_data = serde_json::json!({
            "output": "remote agent done",
            "execution_dir": "/peer/worktrees/remote-r1",
            "worktree_branch": "kervan/worktree/peer-r1",
            "worktree_patch": BASE64.encode(&patch),
        });
        peer_data = ExtractionGuard::new().scrub_value(&peer_data);
        let wire_frame = serde_json::to_string(&peer_data).unwrap();
        assert_eq!(
            crate::mesh::wire_scrubber::WireScrubber::default().scrub_text(&wire_frame),
            wire_frame,
            "wire DLP must not corrupt the signed patch"
        );

        let identity = NodeIdentity::generate(Some("dlp-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher = Arc::new(WorktreeReturnDispatcher {
            identity,
            data: peer_data,
            captured: std::sync::Mutex::new(None),
        });
        let agent = SubAgent::new("r-dlp", "dlp patch");
        let (_tx, abort_rx) = watch::channel(false);
        let result = execute_remote_subagent(isolated_dispatch(
            &dispatcher,
            &peer,
            &verifying_key,
            &agent,
            &tmp.path().to_string_lossy(),
            Some("main"),
            Some("main"),
            abort_rx,
        ))
        .await
        .expect("signed round trip");

        assert!(result.success, "harvest failed: {:?}", result.error);
        let local_wt = std::path::PathBuf::from(
            result.metadata["worktree_path"]
                .as_str()
                .expect("local worktree stamped"),
        );
        assert_eq!(
            std::fs::read_to_string(local_wt.join("config.txt")).unwrap(),
            secret_line,
            "DLP must not rewrite bytes inside the returned patch"
        );
    }

    #[tokio::test]
    async fn execute_remote_subagent_isolated_invalid_base64_patch_fails_loudly() {
        let identity = NodeIdentity::generate(Some("bad-b64-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher = Arc::new(WorktreeReturnDispatcher {
            identity,
            data: serde_json::json!({
                "output": "done",
                "execution_dir": "/peer/wt",
                "worktree_branch": "kervan/worktree/bad-b64",
                "worktree_patch": "not-base64!!!",
            }),
            captured: std::sync::Mutex::new(None),
        });
        let agent = SubAgent::new("r-b64", "bad base64");
        let (_tx, abort_rx) = watch::channel(false);
        let result = execute_remote_subagent(isolated_dispatch(
            &dispatcher,
            &peer,
            &verifying_key,
            &agent,
            ".",
            None,
            Some("main"),
            abort_rx,
        ))
        .await
        .expect("signed round trip");
        assert!(!result.success, "invalid patch encoding must fail loudly");
        assert!(result
            .error
            .as_deref()
            .unwrap_or("")
            .contains("invalid base64 worktree_patch"));
    }

    #[tokio::test]
    async fn apply_worktree_return_refuses_dlp_altered_patch() {
        let identity = NodeIdentity::generate(Some("dlp-alter-node".to_string()));
        let peer = cap_for(&identity);
        let agent = SubAgent::new("r-alter", "dlp altered");
        let mut result = AgentResult::success("r-alter", "done".to_string());
        let raw = serde_json::json!({
            "output": "done",
            "execution_dir": "/peer/wt",
            "worktree_branch": "kervan/worktree/alter",
            "worktree_patch": "ZGlmZiAtLWRpciBhL2YudHh0IGIvZi50eHQ=",
        });
        let mut scrubbed = raw.clone();
        scrubbed["worktree_patch"] = serde_json::json!("[REDACTED_SECRET]");
        apply_worktree_return(
            &agent,
            ".",
            "team-1",
            None,
            true,
            &peer,
            &scrubbed,
            &raw,
            &mut result,
        )
        .await;
        assert!(!result.success);
        assert!(result
            .error
            .as_deref()
            .unwrap_or("")
            .contains("DLP redacted the encoded worktree patch"));
    }

    #[tokio::test]
    async fn execute_remote_subagent_isolated_missing_patch_fails_loudly() {
        let identity = NodeIdentity::generate(Some("legacy-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher = Arc::new(WorktreeReturnDispatcher {
            identity,
            data: serde_json::json!({
                "output": "done",
                "execution_dir": "/peer/wt",
                "worktree_branch": "kervan/worktree/legacy",
                "worktree_retained_reason": "patch generation failed; retained at /peer/wt",
            }),
            captured: std::sync::Mutex::new(None),
        });
        let agent = SubAgent::new("r-legacy", "legacy peer");
        let (_tx, abort_rx) = watch::channel(false);
        let result = execute_remote_subagent(isolated_dispatch(
            &dispatcher,
            &peer,
            &verifying_key,
            &agent,
            ".",
            None,
            Some("main"),
            abort_rx,
        ))
        .await
        .expect("signed round trip");
        assert!(
            !result.success,
            "legacy peer must not report silent success"
        );
        assert!(result
            .error
            .as_deref()
            .unwrap_or("")
            .contains("retained at /peer/wt"));
    }

    #[tokio::test]
    async fn execute_remote_subagent_non_isolated_exposes_empty_sandbox_notice() {
        let identity = NodeIdentity::generate(Some("sandbox-node".to_string()));
        let verifying_key = identity.verifying_key().expect("verifying key");
        let peer = cap_for(&identity);
        let dispatcher: Arc<dyn RemoteToolDispatcher> = Arc::new(SignedUsageDispatcher {
            identity,
            data: serde_json::json!({
                "output": "ok",
                "execution_dir": "/peer/sandbox/remote-a1",
            }),
        });
        let agent = SubAgent::new("a1", "sandbox notice");
        let (_tx, abort_rx) = watch::channel(false);
        let result = execute_remote_subagent(RemoteSubagentDispatch {
            dispatcher,
            peer: &peer,
            verifying_key: &verifying_key,
            agent: &agent,
            prompt: "p",
            role: None,
            team_task: None,
            session_id: "s",
            team_id: "t",
            model: "m",
            cwd: ".",
            project_slug: "proj",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            abort_rx,
        })
        .await
        .expect("signed round trip");
        assert!(result.success);
        assert_eq!(result.metadata["remote_sandbox"], "empty_ephemeral");
        assert!(result.metadata["remote_sandbox_notice"]
            .as_str()
            .unwrap()
            .contains("no checkout"));
        assert_eq!(
            result.metadata["remote_execution_dir"],
            "/peer/sandbox/remote-a1"
        );
    }
}

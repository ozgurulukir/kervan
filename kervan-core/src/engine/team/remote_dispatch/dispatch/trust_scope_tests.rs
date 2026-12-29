//! Regression tests for #1394: the originating workspace trust scope is
//! carried on the `subagent_task` wire payload.

use super::{execute_remote_subagent, RemoteSubagentDispatch};
use crate::engine::team::remote::RemoteNodeCapability;
use crate::engine::team::types::SubAgent;
use crate::engine::trust::{TrustScope, TrustScopeStatus};
use crate::mesh::identity::NodeIdentity;
use crate::mesh::ToolAttestationEnvelope;
use crate::tools::builtins::remote_proxy::{
    MetaToolRpcRequest, MetaToolRpcResponse, RemoteToolDispatcher,
};
use crate::tools::trait_def::{ToolError, ToolResult};
use std::sync::{Arc, Mutex};

fn cap_for(identity: &NodeIdentity) -> RemoteNodeCapability {
    RemoteNodeCapability::new(
        &identity.node_id,
        identity.node_urn.clone(),
        "laptop",
        vec![],
    )
    .with_allowed_projects(vec!["proj".to_string()])
}

struct CapturingDispatcher {
    identity: NodeIdentity,
    captured: Mutex<Vec<serde_json::Value>>,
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
        self.captured.lock().unwrap().push(request.input);
        let result = ToolResult {
            data: serde_json::json!({ "output": "ok" }),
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
async fn execute_remote_subagent_carries_originating_trust_scope_on_the_wire() {
    let identity = NodeIdentity::generate(Some("scope-node".to_string()));
    let verifying_key = identity.verifying_key().expect("verifying key");
    let peer = cap_for(&identity);
    let dispatcher = Arc::new(CapturingDispatcher {
        identity,
        captured: Mutex::new(Vec::new()),
    });
    let agent = SubAgent::new("s1", "scope wire test");

    for scope in [
        TrustScopeStatus::Trusted(TrustScope::ReadOnly),
        TrustScopeStatus::Trusted(TrustScope::Full),
        TrustScopeStatus::Unchecked,
    ] {
        let (_tx, abort_rx) = tokio::sync::watch::channel(false);
        let result = execute_remote_subagent(RemoteSubagentDispatch {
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
            trust_scope: scope,
            abort_rx,
        })
        .await
        .expect("signed round trip");
        assert!(result.success);
    }

    let captured = dispatcher.captured.lock().unwrap();
    assert_eq!(captured.len(), 3);
    let scopes: Vec<&str> = captured
        .iter()
        .map(|input| input["trust_scope"].as_str().expect("string wire field"))
        .collect();
    assert_eq!(scopes, vec!["read-only", "full", "unchecked"]);
}

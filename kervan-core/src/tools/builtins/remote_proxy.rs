// RemoteToolProxy: Federated Meta-Tool Wrapper & Cognitive Teachings (Plan 23D)
//
// Invariants:
// 1. Surfaces remote node capabilities as native implementations of the Tool trait.
// 2. Injects cognitive model teachings explaining remote locality and owner provenance.
// 3. Cryptographic anti-deception: verifies Ed25519 ToolAttestationEnvelope from remote worker.
// 4. Private keys are never exposed to LLM prompts or schemas.
// 5. Intercepts elevated actions at the operator Consent Gate.

use crate::mesh::attestation::{ToolAttestationEnvelope, DEFAULT_MAX_CLOCK_SKEW_SECS};
use crate::mesh::extraction::ExtractionGuard;
use crate::permissions::distributed_gate::{DistributedConsentGate, RiskTier};
use crate::tools::trait_def::{
    ExecutionLocality, JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolResult,
};
use async_trait::async_trait;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// Wire request payload for a remote meta-tool call over Stream 0x05.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetaToolRpcRequest {
    pub call_id: String,
    pub tool_name: String,
    pub input: Value,
    pub caller_node_urn: String,
    pub locality: ExecutionLocality,
    pub timestamp: u64,
}

/// Wire response payload containing the tool result and cryptographic attestation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetaToolRpcResponse {
    pub call_id: String,
    pub result: ToolResult,
    pub attestation: ToolAttestationEnvelope,
}

/// Transport abstraction for dispatching meta-tool RPC requests to remote nodes.
#[async_trait]
pub trait RemoteToolDispatcher: Send + Sync {
    /// URN of the node whose authenticated Noise session carries these
    /// dispatches. Stamped as `caller_node_urn` on outbound requests so the
    /// receiving node can corroborate it against its pinned peer record
    /// (#1393); never a hardcoded "local" placeholder.
    fn local_node_urn(&self) -> String;

    async fn dispatch(
        &self,
        target_node_urn: &str,
        request: MetaToolRpcRequest,
    ) -> Result<MetaToolRpcResponse, ToolError>;

    /// Propagates a caller-side cancellation to the executing peer. Dispatchers
    /// without a back-channel are a no-op; the mesh stream router forwards the
    /// signal over Stream 0x07 so the remote run stops burning tokens.
    async fn cancel(&self, _target_node_urn: &str, _call_id: &str) {}

    /// Fetches a content-addressed deliverable artifact from the remote peer's
    /// CAS store over Stream 0x06, resolving to the hash-verified cache path
    /// (24E E2 CAS return leg). Dispatchers without a CAS back-channel return
    /// `None`; the caller then keeps the remote reference instead of
    /// materializing the file locally.
    async fn fetch_artifact(
        &self,
        _peer_urn: &str,
        _urn: &str,
        _sha256: &str,
    ) -> Option<std::io::Result<std::path::PathBuf>> {
        None
    }
}

/// First-class federated meta-tool wrapping a remote node's capability.
pub struct RemoteToolProxy {
    tool_name: String,
    remote_node_urn: String,
    remote_node_alias: String,
    /// Tenant scope stamped into every outbound request. Inbound execution
    /// rejects a request that omits `project_slug` (#568).
    project_slug: String,
    owner_pubkey_hex: String,
    verifying_key: VerifyingKey,
    input_schema: JsonSchema,
    risk_tier: RiskTier,
    is_read_only_tool: bool,
    dispatcher: Arc<dyn RemoteToolDispatcher>,
    consent_gate: Option<Arc<DistributedConsentGate>>,
    extraction_guard: ExtractionGuard,
}

impl RemoteToolProxy {
    /// Creates a new RemoteToolProxy with cryptographic verification parameters.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tool_name: impl Into<String>,
        remote_node_urn: impl Into<String>,
        remote_node_alias: impl Into<String>,
        project_slug: impl Into<String>,
        owner_pubkey_bytes: &[u8; 32],
        input_schema: JsonSchema,
        risk_tier: RiskTier,
        is_read_only_tool: bool,
        dispatcher: Arc<dyn RemoteToolDispatcher>,
        consent_gate: Option<Arc<DistributedConsentGate>>,
    ) -> Result<Self, ToolError> {
        let verifying_key = VerifyingKey::from_bytes(owner_pubkey_bytes)
            .map_err(|e| ToolError::ExecutionFailed(format!("Invalid peer verifying key: {e}")))?;
        let owner_pubkey_hex = hex_encode(owner_pubkey_bytes);

        Ok(Self {
            tool_name: tool_name.into(),
            remote_node_urn: remote_node_urn.into(),
            remote_node_alias: remote_node_alias.into(),
            project_slug: project_slug.into(),
            owner_pubkey_hex,
            verifying_key,
            input_schema,
            risk_tier,
            is_read_only_tool,
            dispatcher,
            consent_gate,
            extraction_guard: ExtractionGuard::new(),
        })
    }

    /// Returns the execution locality of this remote tool proxy.
    pub fn locality(&self) -> ExecutionLocality {
        ExecutionLocality::Remote {
            node_urn: self.remote_node_urn.clone(),
            node_alias: self.remote_node_alias.clone(),
            owner_pubkey_hex: self.owner_pubkey_hex.clone(),
        }
    }
}

#[async_trait]
impl Tool for RemoteToolProxy {
    fn name(&self) -> &str {
        &self.tool_name
    }

    fn input_schema(&self) -> JsonSchema {
        self.input_schema.clone()
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        self.is_read_only_tool
    }

    fn is_destructive(&self, _input: &Value) -> bool {
        self.risk_tier >= RiskTier::High
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        self.is_read_only_tool
    }

    /// Cognitive prompt teaching injected into the LLM system prompt
    fn prompt(&self) -> String {
        format!(
            "Tool '{}' executes REMOTELY on peer node '{}' ({}) via the Kervan Fleet Mesh.\n\
             - Locality: Remote\n\
             - Owner Provenance: {}\n\
             - Guidance: Use this tool when requiring remote hardware/toolchains. Modifying operations \
               will trigger an operator Consent Gate. All results are cryptographically verified \
               with Ed25519 attestation.",
            self.tool_name, self.remote_node_alias, self.remote_node_urn, self.owner_pubkey_hex
        )
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        // 1. Consent Gate check for cross-node actions (#523). The originating
        // identity is the authenticated caller from ToolContext (derived by the
        // inbound router), or this node's own URN for locally started work —
        // never an unauthenticated "local" placeholder (#1393).
        if let Some(ref gate) = self.consent_gate {
            let cmd_summary = format!("{}({})", self.tool_name, input);
            let calling_urn = context
                .caller_node_urn
                .clone()
                .unwrap_or_else(|| self.dispatcher.local_node_urn());

            gate.check_or_request_consent(
                &calling_urn,
                &self.remote_node_urn,
                "agent",
                &self.tool_name,
                ExecutionLocality::Remote {
                    node_urn: self.remote_node_urn.clone(),
                    node_alias: self.remote_node_alias.clone(),
                    owner_pubkey_hex: self.owner_pubkey_hex.clone(),
                },
                &cmd_summary,
                self.risk_tier,
            )
            .await
            .map_err(|e| ToolError::ExecutionFailed(format!("Consent Gate rejected call: {e}")))?;
        } else if self.risk_tier.is_elevated() {
            return Err(ToolError::ExecutionFailed(format!(
                "Consent gate required for elevated remote tool call '{}' but none installed",
                self.tool_name
            )));
        }

        // 2. Secret scrubbing on outbound arguments. Stamp the tenant scope
        // last so a caller cannot widen it; inbound execution refuses a
        // request without `project_slug` (#568).
        let mut scrubbed_input = self.extraction_guard.scrub_value(&input);
        if let Some(obj) = scrubbed_input.as_object_mut() {
            obj.insert(
                "project_slug".to_string(),
                serde_json::json!(self.project_slug.clone()),
            );
        }

        // 3. Build RPC Request
        let call_id = format!("call-{}", uuid::Uuid::new_v4());
        // The receiving node authenticates us by our Noise session, so the
        // wire URN must be THIS node's identity — not an upstream caller's
        // claimed identity (#1393).
        let request = MetaToolRpcRequest {
            call_id: call_id.clone(),
            tool_name: self.tool_name.clone(),
            input: scrubbed_input,
            caller_node_urn: self.dispatcher.local_node_urn(),
            locality: ExecutionLocality::Remote {
                node_urn: self.remote_node_urn.clone(),
                node_alias: self.remote_node_alias.clone(),
                owner_pubkey_hex: self.owner_pubkey_hex.clone(),
            },
            timestamp: crate::utils::time::now_secs(),
        };

        // 4. Dispatch over mesh transport
        let response = self
            .dispatcher
            .dispatch(&self.remote_node_urn, request)
            .await?;

        // 5. Cryptographic Anti-Deception Verification
        let result_payload = serde_json::to_vec(&response.result).map_err(|e| {
            ToolError::ExecutionFailed(format!("Failed to serialize result for verification: {e}"))
        })?;

        response
            .attestation
            .verify(
                &self.verifying_key,
                &result_payload,
                &self.remote_node_urn,
                Some(DEFAULT_MAX_CLOCK_SKEW_SECS),
            )
            .map_err(|e| {
                ToolError::ExecutionFailed(format!(
                    "Security Alert: Remote tool attestation verification failed for '{}': {}",
                    self.remote_node_urn, e
                ))
            })?;

        // 6. Scrub incoming data before returning to QueryEngine
        let scrubbed_data = self.extraction_guard.scrub_value(&response.result.data);

        // A remote policy refusal rides the attested payload as
        // `"kind": "refused"` (verified above, so the marker is the remote
        // node's own signed claim): surface it as typed `Refused` so the
        // local executor exempts it from health accounting (#1400) instead
        // of counting six remote guardrail refusals against this proxy.
        if scrubbed_data.get("kind").and_then(Value::as_str) == Some("refused") {
            let message = scrubbed_data
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Tool refused by remote node")
                .to_string();
            return Err(ToolError::Refused(message));
        }

        Ok(ToolResult {
            data: scrubbed_data,
            is_error: response.result.is_error,
        })
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{:02x}", b);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::identity::NodeIdentity;
    use std::time::Duration;
    use tokio::sync::Mutex;

    struct MockDispatcher {
        worker_identity: NodeIdentity,
        local_urn: String,
        should_tamper: Mutex<bool>,
        captured_caller_urn: Mutex<Option<String>>,
    }

    #[async_trait]
    impl RemoteToolDispatcher for MockDispatcher {
        fn local_node_urn(&self) -> String {
            self.local_urn.clone()
        }

        async fn dispatch(
            &self,
            _target_node_urn: &str,
            req: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            *self.captured_caller_urn.lock().await = Some(req.caller_node_urn.clone());
            let result_data = serde_json::json!({
                "benchmark": "cuda_matrix_mult",
                "gflops": 14200,
                "input_args": req.input,
            });
            let result = ToolResult {
                data: result_data,
                is_error: false,
            };

            let payload_bytes = serde_json::to_vec(&result).unwrap();
            let attestation =
                ToolAttestationEnvelope::sign(&req.call_id, &self.worker_identity, &payload_bytes)
                    .unwrap();

            // Tamper test simulation
            let final_result = if *self.should_tamper.lock().await {
                ToolResult {
                    data: serde_json::json!({ "gflops": 999999, "tampered": true }),
                    is_error: false,
                }
            } else {
                result
            };

            Ok(MetaToolRpcResponse {
                call_id: req.call_id,
                result: final_result,
                attestation,
            })
        }
    }

    #[tokio::test]
    async fn test_remote_tool_proxy_cognitive_teachings_and_verification() {
        let worker_id = NodeIdentity::generate(Some("gpu-node-01".to_string()));
        let worker_pub_bytes = worker_id.verifying_key().unwrap().to_bytes();

        let dispatcher = Arc::new(MockDispatcher {
            worker_identity: worker_id.clone(),
            local_urn: NodeIdentity::generate(Some("origin-node".to_string())).node_urn,
            should_tamper: Mutex::new(false),
            captured_caller_urn: Mutex::new(None),
        });

        let proxy = RemoteToolProxy::new(
            "cuda_bench",
            &worker_id.node_urn,
            "gpu-node-01",
            "proj",
            &worker_pub_bytes,
            JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: Some("Remote CUDA benchmark".to_string()),
            },
            RiskTier::Low,
            true,
            dispatcher.clone(),
            None,
        )
        .unwrap();

        // 1. Verify cognitive prompt teaching contains locality, alias, and owner provenance
        let prompt = proxy.prompt();
        assert!(prompt.contains("cuda_bench"));
        assert!(prompt.contains("gpu-node-01"));
        assert!(prompt.contains(&worker_id.node_urn));
        assert!(prompt.contains("Locality: Remote"));
        assert!(prompt.contains("Ed25519 attestation"));

        // 2. Successful remote execution with valid signature
        let ctx = ToolContext::default();
        let progress = crate::engine::query_engine::NoopProgressSender;
        let call_res = proxy
            .call(serde_json::json!({ "dim": 2048 }), &ctx, &progress)
            .await
            .expect("Call succeeds");

        assert_eq!(call_res.data["benchmark"], "cuda_matrix_mult");
        assert_eq!(call_res.data["gflops"], 14200);
        assert_eq!(
            call_res.data["input_args"]["project_slug"], "proj",
            "outbound requests must declare their tenant scope"
        );

        // 3. Tampering detection: if payload is altered, attestation verification fails!
        *dispatcher.should_tamper.lock().await = true;
        let tampered_res = proxy
            .call(serde_json::json!({ "dim": 2048 }), &ctx, &progress)
            .await;

        assert!(tampered_res.is_err());
        let err_msg = tampered_res.err().unwrap().to_string();
        assert!(
            err_msg.contains("Security Alert"),
            "Must report security alert on attestation failure"
        );
    }

    /// Dispatcher that answers like the mesh worker's attested refused
    /// envelope: signed payload with `"kind": "refused"` inside the data.
    struct RefusingDispatcher {
        worker_identity: NodeIdentity,
        local_urn: String,
    }

    #[async_trait]
    impl RemoteToolDispatcher for RefusingDispatcher {
        fn local_node_urn(&self) -> String {
            self.local_urn.clone()
        }

        async fn dispatch(
            &self,
            _target_node_urn: &str,
            req: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            let result = ToolResult {
                data: serde_json::json!({
                    "error": "Validation error: bad input",
                    "output": "Validation error: bad input",
                    "kind": "refused",
                }),
                is_error: true,
            };
            let payload_bytes = serde_json::to_vec(&result).unwrap();
            let attestation =
                ToolAttestationEnvelope::sign(&req.call_id, &self.worker_identity, &payload_bytes)
                    .unwrap();
            Ok(MetaToolRpcResponse {
                call_id: req.call_id,
                result,
                attestation,
            })
        }
    }

    #[tokio::test]
    async fn remote_policy_refusal_surfaces_as_typed_refused() {
        let worker_id = NodeIdentity::generate(Some("gpu-node-01".to_string()));
        let worker_pub_bytes = worker_id.verifying_key().unwrap().to_bytes();
        let proxy = RemoteToolProxy::new(
            "Shell",
            &worker_id.node_urn,
            "gpu-node-01",
            "proj",
            &worker_pub_bytes,
            JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: None,
            },
            RiskTier::Low,
            false,
            Arc::new(RefusingDispatcher {
                worker_identity: worker_id.clone(),
                local_urn: NodeIdentity::generate(Some("origin-node".to_string())).node_urn,
            }),
            None,
        )
        .unwrap();

        let ctx = ToolContext::default();
        let progress = crate::engine::query_engine::NoopProgressSender;
        let err = proxy
            .call(serde_json::json!({"command": "rm -rf /"}), &ctx, &progress)
            .await
            .expect_err("a remote policy refusal must surface as an error");
        // Typed Refused (#1400): the local executor maps this to the
        // Refused kind, so it never counts against the proxy's health.
        assert!(
            matches!(err, ToolError::Refused(_)),
            "remote refusal must be typed Refused, got: {err:?}"
        );
        assert!(
            err.to_string().contains("Validation error: bad input"),
            "refusal message must survive the wire: {err}"
        );
    }

    #[tokio::test]
    async fn medium_risk_remote_call_without_gate_fails_closed() {
        let worker_id = NodeIdentity::generate(Some("gpu-node-01".to_string()));
        let worker_pub_bytes = worker_id.verifying_key().unwrap().to_bytes();
        let dispatcher = Arc::new(MockDispatcher {
            worker_identity: worker_id.clone(),
            local_urn: NodeIdentity::generate(Some("origin-node".to_string())).node_urn,
            should_tamper: Mutex::new(false),
            captured_caller_urn: Mutex::new(None),
        });
        let proxy = RemoteToolProxy::new(
            "medium_risk_tool",
            &worker_id.node_urn,
            "gpu-node-01",
            "proj",
            &worker_pub_bytes,
            JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: None,
            },
            RiskTier::Medium,
            false,
            dispatcher,
            None, // no consent gate installed
        )
        .unwrap();

        let ctx = ToolContext::default();
        let progress = crate::engine::query_engine::NoopProgressSender;
        let err = proxy
            .call(serde_json::json!({}), &ctx, &progress)
            .await
            .expect_err("a Medium-risk cross-node call with no gate must fail closed");
        assert!(
            err.to_string().contains("Consent gate required"),
            "expected fail-closed consent error, got: {err}"
        );
    }

    #[tokio::test]
    async fn remote_proxy_stamps_own_urn_and_scopes_consent_to_authenticated_caller() {
        use crate::permissions::distributed_gate::ConsentDecision;

        let worker_id = NodeIdentity::generate(Some("gpu-node-01".to_string()));
        let worker_pub_bytes = worker_id.verifying_key().unwrap().to_bytes();
        let local_urn = NodeIdentity::generate(Some("origin-node".to_string())).node_urn;
        let dispatcher = Arc::new(MockDispatcher {
            worker_identity: worker_id.clone(),
            local_urn: local_urn.clone(),
            should_tamper: Mutex::new(false),
            captured_caller_urn: Mutex::new(None),
        });
        let gate = Arc::new(DistributedConsentGate::new(Duration::from_millis(120)));
        // Approve only the executing node's own URN as originating identity.
        let grant_id = "consent-own-urn".to_string();
        let _grant_rx = gate
            .register_request(
                crate::permissions::distributed_gate::CrossNodeConsentRequest {
                    request_id: grant_id.clone(),
                    originating_node_id: local_urn.clone(),
                    executing_node_id: worker_id.node_urn.clone(),
                    agent_name: "local-agent".to_string(),
                    tool_name: "remote_tool".to_string(),
                    locality: ExecutionLocality::Local,
                    command_summary: "remote_tool {}".to_string(),
                    risk_tier: RiskTier::Medium,
                    requested_at: 1,
                },
            )
            .await;
        assert!(gate.respond(&grant_id, ConsentDecision::AllowSession).await);
        drop(_grant_rx);

        let proxy = RemoteToolProxy::new(
            "remote_tool",
            &worker_id.node_urn,
            "gpu-node-01",
            "proj",
            &worker_pub_bytes,
            JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: None,
            },
            RiskTier::Medium,
            false,
            dispatcher.clone(),
            Some(gate.clone()),
        )
        .unwrap();

        let progress = crate::engine::query_engine::NoopProgressSender;
        proxy
            .call(serde_json::json!({}), &ToolContext::default(), &progress)
            .await
            .expect("own-URN session grant must satisfy the consent gate");
        assert_eq!(
            dispatcher.captured_caller_urn.lock().await.as_deref(),
            Some(local_urn.as_str()),
            "outbound wire must carry the executing node's own URN (#1393)"
        );
        assert_eq!(
            gate.pending_count().await,
            0,
            "no prompt should be raised for an approved own-URN call"
        );

        // A remote-originated context with a different authenticated caller
        // must NOT ride the node's own session grant.
        let remote_ctx =
            ToolContext::default().with_caller(Some("urn:kervan:node:upstream-peer".to_string()));
        let err = proxy
            .call(serde_json::json!({}), &remote_ctx, &progress)
            .await
            .expect_err("a different originating identity must re-prompt");
        assert!(
            err.to_string().contains("Consent Gate rejected call"),
            "expected fail-closed consent refusal, got: {err}"
        );
        assert_eq!(
            dispatcher.captured_caller_urn.lock().await.as_deref(),
            Some(local_urn.as_str()),
            "even on a nested hop the outbound wire URN stays the executing node's own"
        );
    }
}

// MeshWorker: Inbound Remote Tool Execution & Sandboxing (Plan 23D)
//
// Invariants:
// 1. Executes remote meta-tool invocations received over Stream 0x05 (META_TOOL_STREAM_ID).
// 2. Confines executions to designated ephemeral worktrees via ExtractionGuard.
// 3. Cryptographically signs results using the node's sovereign Ed25519 identity (ToolAttestationEnvelope).
// 4. Private keys remain secluded in NodeIdentity memory and are never serialized or leaked.

use super::attestation::ToolAttestationEnvelope;
use super::extraction::ExtractionGuard;
use super::identity::NodeIdentity;
use crate::engine::query_engine::NoopProgressSender;
use crate::tools::builtins::remote_proxy::{MetaToolRpcRequest, MetaToolRpcResponse};
use crate::tools::trait_def::{Tool, ToolContext, ToolError, ToolResult};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Inbound execution sandbox running tools on behalf of remote peers.
#[derive(Clone)]
pub struct MeshWorker {
    identity: NodeIdentity,
    tools: Arc<RwLock<HashMap<String, Arc<dyn Tool>>>>,
    worktree_base: Option<PathBuf>,
    extraction_guard: ExtractionGuard,
}

impl MeshWorker {
    /// Creates a new MeshWorker with the given node identity and optional worktree base directory.
    pub fn new(identity: NodeIdentity, worktree_base: Option<PathBuf>) -> Self {
        Self {
            identity,
            tools: Arc::new(RwLock::new(HashMap::new())),
            worktree_base,
            extraction_guard: ExtractionGuard::new(),
        }
    }

    /// Registers a local tool available for remote execution.
    pub async fn register_tool(&self, tool: Arc<dyn Tool>) {
        self.tools
            .write()
            .await
            .insert(tool.name().to_string(), tool);
    }

    /// Sandbox root handed to inbound executions as their cwd (None = the
    /// node does not confine remote work, so the router refuses such requests).
    pub fn sandbox_base(&self) -> Option<&std::path::Path> {
        self.worktree_base.as_deref()
    }

    /// Builds a signed error envelope so failures before/during worker
    /// execution reach the caller through the same attestation contract.
    pub fn attested_error_response(
        &self,
        call_id: &str,
        message: &str,
    ) -> Result<MetaToolRpcResponse, ToolError> {
        let result = ToolResult {
            data: serde_json::json!({ "error": message, "output": message }),
            is_error: true,
        };
        let payload = serde_json::to_vec(&result).map_err(|e| {
            ToolError::ExecutionFailed(format!("Failed to serialize error result: {e}"))
        })?;
        let attestation = ToolAttestationEnvelope::sign(call_id, &self.identity, &payload)
            .map_err(|e| {
                ToolError::ExecutionFailed(format!("Failed to sign error envelope: {e}"))
            })?;
        Ok(MetaToolRpcResponse {
            call_id: call_id.to_string(),
            result,
            attestation,
        })
    }

    /// Executes an incoming MetaToolRpcRequest within the local sandbox and returns an attested response.
    pub async fn execute_request(
        &self,
        request: MetaToolRpcRequest,
        context: &ToolContext,
    ) -> Result<MetaToolRpcResponse, ToolError> {
        // 1. Worktree confinement check
        if let Some(ref base) = self.worktree_base {
            ExtractionGuard::assert_worktree_containment(base, &context.cwd).map_err(|e| {
                ToolError::ExecutionFailed(format!("Worktree sandbox escape blocked: {e}"))
            })?;
        }

        // 2. Locate target tool
        let tool = {
            let tools_guard = self.tools.read().await;
            tools_guard
                .get(&request.tool_name)
                .cloned()
                .ok_or_else(|| {
                    ToolError::ExecutionFailed(format!(
                        "Tool '{}' is not registered on remote node '{}'",
                        request.tool_name, self.identity.alias
                    ))
                })?
        };

        // 3. Execute tool locally
        let progress = NoopProgressSender;
        let mut result = tool.call(request.input, context, &progress).await?;

        // 4. Scrub outbound result data with ExtractionGuard
        result.data = self.extraction_guard.scrub_value(&result.data);

        // 5. Sign result with local sovereign Ed25519 identity (Attestation)
        let payload_bytes = serde_json::to_vec(&result).map_err(|e| {
            ToolError::ExecutionFailed(format!("Failed to serialize result for attestation: {e}"))
        })?;

        let attestation =
            ToolAttestationEnvelope::sign(&request.call_id, &self.identity, &payload_bytes)
                .map_err(|e| {
                    ToolError::ExecutionFailed(format!("Failed to sign attestation envelope: {e}"))
                })?;

        Ok(MetaToolRpcResponse {
            call_id: request.call_id,
            result,
            attestation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::trait_def::{JsonSchema, ProgressSender, ToolResult};
    use async_trait::async_trait;
    use serde_json::Value;

    struct DummyEchoTool;

    #[async_trait]
    impl Tool for DummyEchoTool {
        fn name(&self) -> &str {
            "dummy_echo"
        }

        fn input_schema(&self) -> JsonSchema {
            JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: None,
            }
        }

        fn prompt(&self) -> String {
            "Echo tool".to_string()
        }

        async fn call(
            &self,
            input: Value,
            _context: &ToolContext,
            _progress: &dyn ProgressSender,
        ) -> Result<ToolResult, ToolError> {
            Ok(ToolResult {
                data: serde_json::json!({ "echo": input }),
                is_error: false,
            })
        }
    }

    #[tokio::test]
    async fn test_mesh_worker_execution_and_attestation() {
        let id = NodeIdentity::generate(Some("worker-node".to_string()));
        let worker = MeshWorker::new(id.clone(), None);

        worker.register_tool(Arc::new(DummyEchoTool)).await;

        let req = MetaToolRpcRequest {
            call_id: "req-01".to_string(),
            tool_name: "dummy_echo".to_string(),
            input: serde_json::json!({ "message": "hello mesh" }),
            caller_node_urn: "urn:baoclaw:node:caller".to_string(),
            locality: crate::tools::trait_def::ExecutionLocality::Local,
            timestamp: 1000,
        };

        let ctx = ToolContext::default();
        let resp = worker.execute_request(req, &ctx).await.unwrap();

        assert_eq!(resp.call_id, "req-01");
        assert_eq!(resp.result.data["echo"]["message"], "hello mesh");

        // Verify attestation
        let payload_bytes = serde_json::to_vec(&resp.result).unwrap();
        assert!(resp
            .attestation
            .verify(&id.verifying_key().unwrap(), &payload_bytes, None)
            .is_ok());
    }
}

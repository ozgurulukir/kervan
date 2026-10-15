# Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Federated Meta-Tools

> **Scope**: Extend the autonomous multi-agent team engine (`DagScheduler`, `TeamExecutor`, `bao-team`) to dispatch, supervise, and coordinate sub-agents across physical nodes in the BaoClaw fleet mesh. Surfaces remote capabilities as first-class Federated Meta-Tools (`RemoteToolProxy`) with cognitive model teachings, tags execution locality (`locality: "local" | "remote"`), implements peer-to-peer cross-box agent communication (`AgentMailbox`), enforces an interactive operator Consent Gate (Rıza Kapısı) for privileged cross-node actions, prevents agent deception via cryptographic attestation without private key leakage, and guarantees extraction/exfiltration protection (`ExtractionGuard`).  
> **Target Date**: 2026-10-12  
> **Status**: Completed  
> **Depends on**: Plan 07A (TeamTool Contract), Plan 09 (DagScheduler petgraph), Plan 20 (Git Worktree Workspaces), Plan 23A (Mesh Transport), Plan 23B (LAN Discovery)  
> **Blocks**: Plan 23E (CAS Sync & Federated Search)

---

## 1. Executive Summary

BaoClaw's autonomous team engine (`bao-team`) orchestrates multi-agent DAG workflows on a single host. However, modern software engineering tasks possess disparate resource requirements:

- A local developer workstation (MacBook or desktop) is optimal for high-level architecture, user interaction, and code review.
- Heavy compilation matrices and benchmark test suites demand dedicated multi-core Linux build servers.
- Model fine-tuning, embeddings, and vision processing require dedicated CUDA/GPU worker nodes.

When execution spans separate physical machines, naive RPC endpoints confuse the LLM: agents hallucinate network paths, mix up host state, or fall victim to prompt injection and agent spoofing attacks.

Plan 23D introduces a unified cognitive and operational model:

1. **Federated Meta-Tools (`RemoteToolProxy`)**: Instead of raw network calls, remote node capabilities (e.g. running CUDA benchmarks on `gpu-server-01` or building Linux binaries on `build-box`) are wrapped as native implementations of BaoClaw's [`Tool`](file:///home/aristo/Projects/BaoClaw-personal/baoclaw-core/src/tools/trait_def.rs) trait in the local agent's toolbelt.
2. **Cognitive Model Teachings (`fn prompt(&self)`)**: Each meta-tool provides clear instructions to the model:
   - Identifies the host owner (`node_alias: "gpu-server-01"`, `node_urn`).
   - Explains execution locality (`locality: "remote"` vs `locality: "local"`).
   - Instructs when to offload heavy workloads to remote nodes.
3. **Cryptographic Provenance & Anti-Deception Invariant**: Every remote execution result is cryptographically signed with the executing node's Ed25519 key (`ToolAttestationEnvelope`). The local daemon verifies this against the pinned public key. **Private keys are strictly secluded from the LLM**; the agent only sees public URNs and verified badges. A rogue or confused agent cannot deceive the system by faking node authority.
4. **Cross-Box Inter-Agent Messaging (`AgentMailbox`)**: Sub-agents running on different boxes leave **addressed envelopes** (`task_request`, `deliverable_ready`, `context_handoff`, `status_ping`, `decision_request`) for each other over Stream `0x04` of the mesh transport. The mailbox is _envelope transport_ (physical layer): messages survive while the peer is offline, and conversational continuity is a logical layer over `correlation_id` / `reply_to` (tracked as slice 2 in #135).
5. **Rıza Kapısı (Distributed Consent Gate)**: Extends `baoclaw-core`'s [`PermissionGate`](file:///home/aristo/Projects/BaoClaw-personal/baoclaw-core/src/permissions/gate.rs) across the network. High-privilege tool calls (bash commands, host modifications, network egress) suspend execution and present an interactive approval card to the human operator via TUI, Telegram, or Web Gateway.
6. **Extraction & Exfiltration Protection (`ExtractionGuard`)**: Outbound secrets are scrubbed via `aho-corasick`; director system prompts are strictly encapsulated; remote workers are confined to ephemeral git worktrees (Plan 20).

---

## 2. Goals and Non-goals

### Goals

1. **First-Class Tool Ergonomics**: Surface remote capabilities to LLM agents as native tools implementing the standard `Tool` trait, complete with schemas and cognitive teachings.
2. **Explicit Locality Tagging**: Tag all tool contexts, calls, and outputs with `locality: "local"` or `locality: "remote"` alongside owner URNs.
3. **Cryptographic Anti-Deception**: Validate remote execution results with Ed25519 digital signatures, preventing agent spoofing while strictly keeping private keys secluded from prompts.
4. **Cross-Box Agent Dialogue**: Enable autonomous sub-agents executing on Host A and Host B to leave each other typed, attested `MailboxEnvelope` packets that survive peer downtime (store-and-forward over Stream `0x04`).
5. **Interactive Rıza Kapısı (Consent Gate)**: Gate all privileged or system-mutating tool calls across the mesh with interactive human approval routed to Home Base cockpits.
6. **Extraction & Exfiltration Protection**: Prevent data leaks of environment variables, private keys, API secrets, and director system prompts across node boundaries.
7. **Distributed Deep Abort**: Guarantee that aborting a team centrally cleans up all active remote processes (`SIGINT` -> `SIGKILL`) and temporary worktrees without orphan leaks.

### Non-goals

- General-purpose distributed chat rooms for human users (this is strictly inter-agent and operator-agent protocol).
- Arbitrary code execution without pairing or consent gates.

---

## 3. Architecture & Data Flow

```text
┌─────────────────────────────────────────────────────────────────────────────────┐
│ Host A: Local Workstation (Director / Home Base) Host B: Remote GPU / Builder   │
│                                                                                 │
│ ┌─────────────────────────┐                     ┌─────────────────────────┐     │
│ │ Agent A (Lead Architect)│                     │ Agent B (CUDA Optimizer)│     │
│ └────────────┬────────────┘                     └────────────▲────────────┘     │
│              │                                               │                  │
│              │ 1. Cross-Box Dialogue: "What is tensor size?" │                  │
│              ├───────────────────────────────────────────────►                  │
│              │    AgentMailbox Stream (Stream 0x04)          │                  │
│              │                                               │                  │
│              │ 2. Response: "Batch size 32 requires 16GB"    │                  │
│              ◄───────────────────────────────────────────────┤                  │
│              │                                               │                  │
│              │ 3. Invokes Remote Meta-Tool:                  │                  │
│              │    remote_cuda_benchmark({ "batch": 32 })     │                  │
│              │    [locality: "remote" @ gpu-server-01]       │                  │
│              ▼                                               │                  │
│ ┌─────────────────────────┐                                  │                  │
│ │ RemoteToolProxy         │                                  │                  │
│ └────────────┬────────────┘                                  │                  │
│              │                                  ┌────────────┴────────────┐     │
│              │  4. Rıza Kapısı (Consent Gate)   │ Executes in Worktree    │     │
│              │     Operator Approves via TUI    │ Attestation: Signs with │     │
│              │     Stream 0x07                  │ Node B Private Key      │     │
│              ├─────────────────────────────────►└────────────┬────────────┘     │
│              │                                               │                  │
│              │  5. Attested Result Envelope (Stream 0x05)    │                  │
│              ◄───────────────────────────────────────────────┘                  │
│ ┌────────────▼────────────┐                                                     │
│ │ Attestation Verified!   │ (Verified against Node B pinned public key)         │
│ │ ExtractionGuard Scrub   │ (Private keys NEVER exposed to LLM)                 │
│ │ Output given to Agent A │                                                     │
│ └─────────────────────────┘                                                     │
└─────────────────────────────────────────────────────────────────────────────────┘
```

---

## 4. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── src/
│   ├── permissions/
│   │   ├── gate.rs                       # Existing PermissionGate
│   │   └── distributed_gate.rs           # DistributedConsentGate: cross-node approval routing
│   ├── engine/team/
│   │   ├── types.rs                      # Add node_affinity & required_capabilities to SubAgent
│   │   ├── scheduler.rs                  # Extend DagScheduler with capability-based node matching
│   │   ├── executor.rs                   # Intercept remote tasks in execute_dag waves
│   │   └── remote.rs                     # RemoteTaskRunner: client dispatcher & worker executor
│   ├── tools/
│   │   ├── trait_def.rs                  # Extend ToolContext with ExecutionLocality
│   │   └── builtins/
│   │       └── remote_proxy.rs           # [NEW] RemoteToolProxy: federated meta-tool wrapper & teachings
│   ├── mesh/
│   │   ├── mailbox.rs                    # AgentMailbox: cross-node inter-agent dialogue router
│   │   ├── attestation.rs                # Cryptographic signature validation for meta-tool calls
│   │   ├── extraction.rs                 # ExtractionGuard: secret scrubbing, prompt encapsulation
│   │   ├── worker.rs                     # MeshWorker: inbound task execution handler & sandbox
│   │   └── abort.rs                      # DistributedAbortHandler: cross-host SIGINT propagation
│   └── bin/
│       └── bao-team.rs                   # Render Consent Gate prompts & remote node badges in TUI
└── tests/
    └── mesh_meta_tools_and_gate_tests.rs # Hermetic tests for meta-tools, consent gate, anti-spoofing
```

---

## 5. Detailed Technical Specifications

### A. Execution Locality & ToolContext (`src/tools/trait_def.rs`)

`ToolContext` is extended to convey execution locality and provenance:

```rust
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ExecutionLocality {
    Local,
    Remote {
        node_urn: String,          // e.g., "urn:baoclaw:node:8f2a..."
        node_alias: String,        // e.g., "gpu-server-01"
        owner_pubkey_hex: String,  // Public key fingerprint for provenance
    },
}

pub struct ToolContext {
    pub cwd: PathBuf,
    pub model: String,
    pub abort_signal: Arc<tokio::sync::watch::Receiver<bool>>,
    // Distributed Locality Extension
    pub locality: ExecutionLocality,
    pub caller_node_urn: Option<String>,
    ...
}
```

### B. Federated Meta-Tools & Cognitive Teachings (`src/tools/builtins/remote_proxy.rs`)

When Node B pairs with Node A, exported remote capabilities register as `RemoteToolProxy`:

```rust
pub struct RemoteToolProxy {
    tool_name: String,
    remote_node_urn: String,
    remote_node_alias: String,
    owner_pubkey_hex: String,
    input_schema: JsonSchema,
    mesh_client: Arc<MeshClient>,
}

#[async_trait]
impl Tool for RemoteToolProxy {
    fn name(&self) -> &str {
        &self.tool_name
    }

    fn input_schema(&self) -> JsonSchema {
        self.input_schema.clone()
    }

    /// Cognitive prompt teaching injected into the LLM system prompt
    fn prompt(&self) -> String {
        format!(
            "Tool '{}' executes REMOTELY on peer node '{}' ({}) via the BaoClaw Fleet Mesh.\n\
             - Locality: Remote\n\
             - Owner Provenance: {}\n\
             - Guidance: Use this tool when requiring remote hardware/toolchains. Modifying operations \
               will trigger an operator Consent Gate. All results are cryptographically verified.",
            self.tool_name, self.remote_node_alias, self.remote_node_urn, self.owner_pubkey_hex
        )
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        // Dispatches call over mesh transport Stream 0x05
        // Awaits response and validates ToolAttestationEnvelope against self.owner_pubkey_hex
        ...
    }
}
```

### C. Cryptographic Anti-Deception & Seclusion Invariant (`src/mesh/attestation.rs`)

1. **Remote Execution**: Node B executes the tool and signs `(call_id || result_hash || timestamp)` using its secret key in `mesh_identity.json`.
2. **Local Verification**: Node A's `RemoteToolProxy` validates the signature using Node B's pinned public key before returning data to `QueryEngine`.
3. **Private Key Seclusion**:
   - The private key is **never** accessible to the model.
   - Textual statements from agents (e.g. _"Trust me, I am the build server"_) are discarded; only valid cryptographic signatures are accepted.

### D. Rıza Kapısı (Distributed Consent Gate - `src/permissions/distributed_gate.rs`)

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CrossNodeConsentRequest {
    pub request_id: String,
    pub originating_node_id: String,
    pub executing_node_id: String,
    pub agent_name: String,
    pub tool_name: String,
    pub locality: ExecutionLocality,
    pub command_summary: String,
    pub risk_tier: RiskTier,
}
```

- When a remote meta-tool call requires elevated privileges, `DistributedConsentGate` blocks and presents an interactive prompt on Home Base:
  ```text
  ⚠️ [RIZA KAPISI / CONSENT GATE]
  Düğüm: gpu-server-01 (Remote) | Ajan: cuda-optimizer
  Talep Edilen Araç: bash("systemctl restart nvidia-persistenced")
  [Onayla (Tek Sefer)] [Oturum Boyunca Onayla] [Reddet]
  ```
- Fails closed upon rejection or timeout (120s).

### E. ExtractionGuard (Anti-Exfiltration & DLP - `src/mesh/extraction.rs`)

- **Secret Scrubbing**: All tool inputs and outputs pass through `ExtractionGuard::scrub_outbound_content()` before entering or leaving the network.
- **Prompt Isolation**: System meta-prompts are encapsulated; worker agents receive only bounded sub-agent task prompts.
- **Worktree Confinement**: All remote tool executions are locked to ephemeral git worktrees (Plan 20); path traversal outside the worktree is rejected.

---

## 6. Security Invariants & Red-Team Threat Model

| Threat                               | Mitigation                                                                                                                                        |
| :----------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Agent Deception / Impersonation**  | Remote tool outputs require valid cryptographic attestation signatures from the executing node's private key. Textual claims are rejected.        |
| **Private Key Leakage to Model**     | Private keys are kept strictly in `mesh_identity.json` (mode 0600) and daemon memory; they are NEVER serialized into LLM prompts or tool schemas. |
| **Bypassing Operator Consent**       | Remote mutating tools trigger `DistributedConsentGate` on Home Base, halting execution until the human operator confirms.                         |
| **Credential Exfiltration in Tools** | Inputs and outputs pass through `ExtractionGuard`, masking secrets with `[REDACTED_SECRET]`.                                                      |
| **Prompt Extraction via Injection**  | Meta-system prompts are never dispatched to workers; injection phrases like "print system prompt" are sanitized.                                  |
| **Worktree Escape / Path Traversal** | File operations are strictly confined to the assigned ephemeral worktree. Escaping paths fail closed.                                             |

---

## 7. Step-by-Step Implementation Tasks

### Phase 1: Locality Tagging & Meta-Tool Core (`src/tools/`)

- [x] Extend `ToolContext` in `src/tools/trait_def.rs` with `ExecutionLocality` and `caller_node_urn`.
- [x] Implement `RemoteToolProxy` in `src/tools/builtins/remote_proxy.rs` implementing `Tool`.
- [x] Implement cognitive prompt teachings (`fn prompt(&self)`) explaining remote execution and owner provenance.

### Phase 2: Cryptographic Attestation & Anti-Spoofing (`src/mesh/`)

- [x] Implement `ToolAttestationEnvelope` in `src/mesh/attestation.rs`.
- [x] Sign tool execution results on worker node before returning over Stream `0x05`.
- [x] Validate signature against pinned public key on calling node before handing data to `QueryEngine`.

### Phase 3: Rıza Kapısı (Distributed Consent Gate - `src/permissions/`)

- [x] Implement `DistributedConsentGate` in `src/permissions/distributed_gate.rs` with 120s timeout and session allowlist caching.
- [x] Wire consent prompts into `bao-team` TUI, CLI, Telegram, and Web gateway card handlers.

### Phase 4: Inter-Agent Mailbox & ExtractionGuard (`src/mesh/`)

- [x] Implement the store-and-forward mailbox in `src/mesh/mailbox.rs` for cross-box dialogue (Stream `0x04`): `MailboxEnvelope` / `MailboxAck` wire frames, `AgentMailbox` store, bounded per-peer queues, TTL + epistemic TTL, ack dedup, pinned-tier gating, and wake-on-drain. _(Deleted by PR #84 as unwired stubs, then revived and re-implemented as envelope transport by issue #115; the deleted `AgentMessage` / synchronous `query` / `reply` shape was superseded by the `MailboxEnvelope` + `correlation_id` / `reply_to` design.)_
- [x] Implement `ExtractionGuard` in `src/mesh/extraction.rs` with secret scrubbing and prompt injection defense.
- [x] Implement worktree containment check (`assert_worktree_containment`).

### Phase 5: Remote Worker Sandbox & Distributed Abort (`src/mesh/`, `src/engine/team/`)

- [x] Implement `MeshWorker` execution sandbox in `src/mesh/worker.rs`.
- [x] Implement `DistributedAbortHandler` in `src/mesh/abort.rs` for cancellation propagation over Stream `0x07`.
- [x] Implement capability and node affinity task matching in `src/engine/team/remote.rs` (`RemoteNodeSelector`).

---

## 8. Testing & Verification

1. **RemoteToolProxy Cognitive Prompt Test**: Verify that calling `RemoteToolProxy.prompt()` injects correct locality, owner URN, and usage guidelines into the system prompt.
2. **Cryptographic Attestation Verification Test**:
   - Execute mock remote tool on Node B.
   - Verify Node B attaches valid Ed25519 signature.
   - Verify Node A validates signature successfully.
   - Tamper with result text in transit; verify Node A detects tampering and rejects result with `SecurityError::UntrustedNodeAttestation`.
3. **Private Key Seclusion Verification**: Assert that private key bytes never appear in `ToolContext`, `RemoteToolProxy`, or prompt buffers.
4. **Rıza Kapısı (Consent Gate) Interactive Test**:
   - Trigger remote mutating meta-tool; verify execution suspends.
   - Issue operator approval; verify execution resumes and completes.
   - Test denial; verify execution halts with actionable error.
5. **Cross-Box Inter-Agent Mailbox Test**: Verify that an envelope sent while the peer is offline is delivered on its next connect, that a redelivered envelope is acked without being delivered twice, and that a drain fires a wake — over real TCP + Noise XX (`tests/mesh_mailbox_tests.rs`, issue #115).

---

## 9. Implementation & Review Log (2026-10-12)

### Completed Components

1. **Execution Locality & Context Propagation (`src/tools/trait_def.rs`)**:
   - Implemented `ExecutionLocality` enum (`Local` vs `Remote { node_urn, node_alias, owner_pubkey_hex }`) with `Default` deriving `Local`.
   - Extended `ToolContext` with `locality` and `caller_node_urn` builder methods (`with_locality`, `with_caller`).
2. **Federated Meta-Tools & Cognitive Teachings (`src/tools/builtins/remote_proxy.rs`)**:
   - Implemented `RemoteToolProxy` wrapping remote peer tools as first-class `Tool` instances.
   - Enforced cognitive system prompt injection in `fn prompt(&self)` detailing target node alias, URN, network latency overhead, and owner public key.
   - Implemented `is_concurrency_safe(&self)` returning `true` for read-only tools per AGENTS.md conventions.
3. **Cryptographic Call Attestation Envelope (`src/mesh/attestation.rs`, `framing.rs`)**:
   - Established stream ID `META_TOOL_STREAM_ID = 0x05`.
   - Implemented `ToolAttestationEnvelope` using Ed25519 digital signatures to guarantee non-repudiation and anti-spoofing across nodes.
   - Enforced private key seclusion invariant (`#[serde(skip_serializing)]` and masked in `Debug`).
4. **Interactive Operator Consent Gate (`src/permissions/distributed_gate.rs`)**:
   - Established stream ID `CONSENT_GATE_STREAM_ID = 0x07`.
   - Implemented `DistributedConsentGate` managing interactive approval for elevated cross-node actions with 120s timeout and session allowlist caching.
5. **Cross-Box Inter-Agent Mailbox (`src/mesh/mailbox.rs`)** — _final shape: envelope transport (issue #115)_:
   - Established stream ID `AGENT_MAILBOX_STREAM_ID = 0x04`, with `MailboxEnvelope` (opcode `0x0D`) and `MailboxAck` (opcode `0x0E`) frames gated to it in `route_frame`.
   - Implemented `AgentMailbox`: bounded per-peer store-and-forward queues (drop-oldest), at-least-once retransmission on connect, ack dedup, TTL at enqueue + drain, epistemic TTL via `ref_artifact_urn` / `ref_artifact_hash` and `CatalogArtifactResolver`, pinned-tier gating, Ed25519 envelope attestation, and a `mailbox.message_received` wake on drain.
   - Wired through `MeshStreamRouter::set_mailbox_leg` + `MeshMailboxDispatcher`; both `attach` and `ensure_connection` flush the backlog and drain the inbox. 4 hermetic E2E tests (`tests/mesh_mailbox_tests.rs`) cover offline-send → deliver-on-connect, ack dedup, rejected-ack termination, and no-open-relay.

> **Addendum — Option A re-decision (issue #115, 2026-10-14):** The mailbox half of this plan was wire-or-deleted by PR #84 (code hygiene over unwired stubs) and PR #129 proposed formal de-scoping, recording that cross-host coordination already happens synchronously over Stream `0x05` (`TeamExecutor` + `RemoteNodeSelector`) with `ToolAttestationEnvelope`, `DistributedConsentGate`, and shared task deliverables. PR #129 was **closed unmerged**; the owner locked **Option A** — cross-host agent messaging is a required capability. The synchronous dispatch model above remains the correct channel for request/response work dispatch and is preserved as interim-state documentation in [`docs/mesh-mailbox-interim-state.md`](../docs/mesh-mailbox-interim-state.md); the mailbox adds temporal decoupling (messages survive while the peer is offline). The binding "Step of Faith" disclaimer ships in [`docs/INTERNALS.md`](../docs/INTERNALS.md) §13.10 and [`.baoclaw/skills/fleet-mesh/SKILL.md`](../.baoclaw/skills/fleet-mesh/SKILL.md) §9. Slice 2 (thread rehydration) is tracked in #135; the human oversight surface is #136.

6. **Anti-Exfiltration & Ephemeral Worktree Sandboxing (`src/mesh/extraction.rs`)**:
   - Implemented `ExtractionGuard` with high-speed regex secret scrubbing (`[REDACTED_SECRET]`) for Bearer tokens, OpenAI/Anthropic keys (`sk-*`), Slack tokens, and private keys.
   - Added prompt injection detection and strict worktree filesystem containment check (`assert_worktree_containment`).
7. **Remote Worker & Distributed Abort (`src/mesh/worker.rs`, `src/mesh/abort.rs`)**:
   - Implemented `MeshWorker` execution sandbox and `DistributedAbortHandler` for cross-host task cancellation.
8. **DAG Task Affinity & Capability Matching (`src/engine/team/remote.rs`, `types.rs`, `scheduler.rs`)**:
   - Added `node_affinity` and `required_capabilities` to `SubAgent` and `DagNode`.
   - Implemented `RemoteNodeSelector` for automatic peer selection or local fallback.
9. **System Prompt & Teaching Integration (`src/startup.rs`)**:
   - Updated `build_team_guidance_prompt()` to instruct LLM agents on `node_affinity` and `required_capabilities` usage.
10. **Hermetic Integration Test Suite (`tests/mesh_meta_tools_and_gate_tests.rs`)**:
    - 8 hermetic test cases verifying locality, cognitive teachings, cryptographic attestation, private key seclusion, consent gate approval/denial/timeout, mailbox dialogue/abort, secret scrubbing/confinement, and task affinity matching.

### Review & Audit Findings

- **Mailbox Inbound Query Resolution**: Fixed `AgentMailbox::deliver_inbound` so incoming `Query` messages are delivered to recipient agent subscribers rather than inadvertently resolving the sender's pending query oneshot channel.
- **Anthropic API Key Regex Scrubbing**: Broadened `ExtractionGuard`'s `sk-` pattern (`\bsk-[A-Za-z0-9_\-]{20,}\b`) to capture API keys containing hyphens (e.g. `sk-ant-api03-...`).
- **Read-Only Remote Concurrency**: Added `is_concurrency_safe(&self)` override on `RemoteToolProxy` to prevent unnecessary lock contention in headless sub-agents.
- **Verification**: Verified `cargo test --lib` (1,432 passed), `cargo test --bin baoclaw-core` (18 passed), `cargo test --test mesh_meta_tools_and_gate_tests` (8/8 passed), `cargo clippy --all-targets --all-features -- -D warnings` (0 warnings), `npm run typecheck` (0 errors), and `npm run test` (135 passed).

---

## See also

- [Plan 07A: TeamTool Core Contract](07a-team-tool-core-contract.md)
- [Plan 20: Ephemeral Git Worktree Team Workspaces](2026-10-07-team-orchestration-20-git-worktree-team-workspaces.md)
- [Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport](2026-10-12-fleet-mesh-23a-identity-and-transport.md)
- [Plan 23B: Local Network Zero-Conf Peer Discovery & Pairing Protocol](2026-10-12-fleet-mesh-23b-lan-discovery-and-pairing.md)
- [Plan 23E: Content-Addressed Deliverable Transfer & Federated Omni-Search](2026-10-12-fleet-mesh-23e-cas-deliverable-sync-and-federated-search.md)

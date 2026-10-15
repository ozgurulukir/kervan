# Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport

> **Scope**: Establish sovereign node identity, Ed25519 public-key infrastructure, automatic wire-level public key exchange with first-encounter Consent Gate pinning, mutual authentication handshakes, cryptographic call attestation, and multiplexed encrypted transport for inter-daemon communications across physical and virtual hosts. Adopts mature Rust ecosystem crates (`ed25519-dalek`, `snow`, `tokio-util`) and guarantees complete private key seclusion to prevent agent spoofing and deception. Forms the foundational security and communication layer for the BaoClaw Distributed Fleet Mesh.  
> **Target Date**: 2026-10-14  
> **Status**: Completed (2026-10-12)  
> **Depends on**: Plan 17 (Fleet Event Bus), Plan 20B (Config Schema Typing & Operational Knobs), Plan 20E (Hierarchical Config Scoping)  
> **Blocks**: Plan 23B (LAN Discovery), Plan 23C (Event Bus Bridge), Plan 23D (Remote Team Dispatch), Plan 23E (CAS Sync & Federated Search)

---

## 1. Executive Summary

As BaoClaw expands beyond single-machine execution into multi-host fleets, the primary architectural invariant is **Zero-Trust Sovereign Node Security**. Connecting daemons across physical hosts (e.g., local developer laptops, remote Linux build nodes, GPU workstations, and cloud instances) must never compromise local execution security or expose secrets.

Plan 23A establishes the cryptographic foundation and secure transport primitives for Phase 5 using battle-tested Rust libraries:

1. **Standard Cryptographic Crates**:
   - `ed25519-dalek` (`v2.1`): Standard, audited Rust library for node keypair generation, signature creation, and verification.
   - `snow` (`v0.9`): The official Rust implementation of the Noise Protocol Framework (`Noise_XX_25519_ChaChaPoly_BLAKE2s`), providing mutual public-key authentication, forward secrecy, and authenticated encryption without X.509 CA overhead (the same protocol foundation used by WireGuard and Tailscale).
   - `tokio-util` (`v0.7`): `LengthDelimitedCodec` for zero-copy, length-prefixed packet framing over async Tokio TCP streams.
2. **Sovereign Node Identity & Ownership Metadata**: Every `baoclaw-core` daemon generates and owns an Ed25519 keypair persisted in `~/.baoclaw/mesh_identity.json` (mode `0600`). The node is permanently addressed by its cryptographic URN (`urn:baoclaw:node:<hex_fingerprint>`) and an operator-configured human-readable alias.
3. **Automatic Public Key Exchange with First-Encounter Consent Gate Pinning**:
   - During the Noise XX handshake, nodes **automatically exchange their public keys** over the wire.
   - If the remote public key is not yet in `mesh_peers.json` (First Encounter), the connection is placed in a quarantined `PendingConsent` state and triggers the **Consent Gate (Rıza Kapısı)** on the operator's cockpit.
   - Once the operator confirms the pairing (with SAS PIN verification), the daemon **automatically records and pins the public key** into `~/.baoclaw/mesh_peers.json` alongside the assigned `TrustTier`.
   - **Zero-Touch Future Reconnection**: All subsequent connections re-authenticate against the pinned key automatically without prompting the operator again.
   - **Tamper Resistance**: If a known peer's public key ever changes, the connection fails closed with `PublicKeyTamperedAlert`.
4. **Cryptographic Attestation & Anti-Deception**: All remote tool calls and outputs are cryptographically signed using the executing node's private key (`ToolAttestationEnvelope`). The calling daemon validates this signature using the remote peer's pinned public key. This completely prevents hostile or confused agents from impersonating nodes or faking execution outcomes.
5. **Strict Private Key Seclusion Invariant**: Private keys are strictly confined to `~/.baoclaw/mesh_identity.json` and memory buffers inside the core daemon. They are **never** passed into model context windows, prompt templates, tool schemas, or telemetry streams.
6. **Typed Mesh Configuration**: A strongly typed `mesh: MeshConfig` section is integrated into `BaoclawConfig` (Plan 20B pattern). Following the Plan 20E security invariant, mesh configurations can only be set globally (`~/.baoclaw/config.json`) and are strictly forbidden from project-local config overrides.
7. **Pinned Peer Registry & Trust Tiers**: Known and paired peers are recorded in `~/.baoclaw/mesh_peers.json` with assigned trust tiers (`Admin`, `Director`, `Worker`, `Observer`), authorized project patterns, and last-seen timestamps.
8. **Transport Extraction Protection (Scrubber)**: Before frames exit the network interface, outbound packets pass through a wire-level secret scrubber (`aho-corasick`) that masks API tokens, bearer keys, and `.env` credentials with `[REDACTED_SECRET]`.

---

## 2. Goals and Non-goals

### Goals

1. **Zero-Trust Cryptographic Identity**: Immutable, cryptographically verifiable identity rooted in an Ed25519 keypair (`ed25519-dalek`).
2. **Battle-Tested Noise XX Transport**: End-to-end encrypted, mutually authenticated transport using `snow` (`Noise_XX_25519_ChaChaPoly_BLAKE2s`).
3. **Automatic Public Key Exchange**: Seamlessly transmit public keys during handshake, eliminating tedious manual copy-pasting of 64-character hex strings.
4. **First-Encounter Consent Gate Pinning**: Require operator consent on first contact; on approval, automatically persist and pin the public key in `mesh_peers.json`.
5. **Zero-Touch Reconnection**: Automatically authenticate subsequent connections against pinned keys without repeated prompts.
6. **Cryptographic Call Attestation**: Digitally sign remote tool calls and tool execution results with Ed25519 private keys, validating them against pinned public keys.
7. **Absolute Private Key Seclusion**: Guarantee that node private keys are never exposed to LLM context windows, preventing confused deputy and agent impersonation attacks.
8. **Single-Socket Stream Multiplexing**: Multiplex logical channels (Heartbeat, Event Bus, Agent Mailbox, Meta-Tools, CAS File Streaming, Consent Signals) over a single persistent TCP connection per peer via `tokio-util`.
9. **Wire-Level Extraction Defense**: Mask API keys, certificates, and private credentials before transmitting over the network.
10. **Strict Config Isolation**: Enforce the Plan 20E rule: untrusted repository workspaces cannot alter mesh peers, listen ports, or trust policies.

### Non-goals

- Local network automatic zero-conf peer discovery (implemented in Plan 23B using `mdns-sd`).
- Cross-host event forwarding or cache invalidation (implemented in Plan 23C).
- Multi-agent cross-box messaging and task execution (implemented in Plan 23D).

---

## 3. Architecture & Data Flow

```text
┌─────────────────────────────────────────────────────────────────────────────────┐
│ Host A (Home Base / Director)                   Host B (Remote Worker / GPU)     │
│                                                                                 │
│ ┌─────────────────────────┐                     ┌─────────────────────────┐     │
│ │   ~/.baoclaw/           │                     │   ~/.baoclaw/           │     │
│ │   mesh_identity.json    │                     │   mesh_identity.json    │     │
│ │   (PRIVATE KEY SECLUDED)│                     │   (PRIVATE KEY SECLUDED)│     │
│ └────────────┬────────────┘                     └────────────┬────────────┘     │
│              │                                               │                  │
│              │  1. snow Noise_XX Handshake:                  │                  │
│              │     Automatic Public Key Exchange (e, s)      │                  │
│ ┌────────────▼────────────┐◄════════════════════════════════►┌────────────▼────────────┐     │
│ │   MeshTransportServer   │                                  │   MeshTransportServer   │     │
│ └────────────┬────────────┘                                  └────────────┬────────────┘     │
│              │                                                            │                  │
│              ▼                                                            ▼                  │
│     Is Peer in mesh_peers.json?                                  Is Peer in mesh_peers.json? │
│     ├── YES: Pinned Key matches?                                 ├── YES: Pinned Key matches?│
│     │   ├── MATCH -> [Active Session]                            │   ├── MATCH -> [Active]   │
│     │   └── MISMATCH -> [Tamper Alert, Abort]                    │   └── MISMATCH -> [Abort] │
│     └── NO (First Encounter):                                    └── NO (First Encounter):   │
│         ├── State: PendingConsent                                    ├── State: Pending      │
│         │                                                            │                       │
│         ▼                                                            ▼                       │
│ ┌─────────────────────────┐                                ┌─────────────────────────┐       │
│ │ First Encounter Gate    │                                │ First Encounter Gate    │       │
│ │ [Consent Gate Prompt]   │                                │ [Consent Gate Prompt]   │       │
│ │ SAS PIN: 742-109        │                                │ SAS PIN: 742-109        │       │
│ │ Operator Grants Consent │                                │ Operator Grants Consent │       │
│ └────────────┬────────────┘                                └────────────┬────────────┘       │
│              │                                                          │                    │
│              ▼                                                          ▼                    │
│   AUTOMATICALLY PIN & SAVE                                   AUTOMATICALLY PIN & SAVE        │
│   to ~/.baoclaw/mesh_peers.json                              to ~/.baoclaw/mesh_peers.json   │
│              │                                                          │                    │
│              ▼                                                          ▼                    │
│ ┌──────────────────────────────────────────────────────────────────────────────────┐         │
│ │  Active Multiplexed Encrypted Session (Noise_XX Transport State)                 │         │
│ │  [Stream 0: Heartbeat]  [Stream 1: FleetBus]  [Stream 2: Agent Mailbox]          │         │
│ │  [Stream 3: Telemetry]  [Stream 4: CAS Sync]  [Stream 5: Consent Gate]           │         │
│ └──────────────────────────────────────────────────────────────────────────────────┘         │
└─────────────────────────────────────────────────────────────────────────────────┘
```

---

## 4. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── Cargo.toml                            # Add ed25519-dalek = "2.1", snow = "0.9", aho-corasick = "1.1"
├── src/
│   ├── config.rs                         # Add typed MeshConfig to BaoclawConfig; enforce allowlist
│   ├── mesh/                             # Distributed Fleet Mesh Module
│   │   ├── mod.rs                        # Public mesh module facade & status types
│   │   ├── identity.rs                   # NodeIdentity: ed25519-dalek key generation & URN parsing
│   │   ├── attestation.rs                # ToolAttestationEnvelope: signature generation & validation
│   │   ├── peers.rs                      # PeerRegistry: JSON storage, automatic key pinning, trust tiers
│   │   ├── transport.rs                  # MeshTransport: TCP server/client, connection pooling, backoff
│   │   ├── framing.rs                    # tokio-util LengthDelimitedCodec packet framing & multiplexing
│   │   ├── noise.rs                      # snow Noise_XX handshake, automatic key exchange & encryption
│   │   └── wire_scrubber.rs              # Wire-level extraction protection & secret scrubbing
│   ├── startup.rs                        # Initialize NodeIdentity, PeerRegistry, and MeshTransport listener
│   └── main.rs                           # CLI commands: baoclaw mesh id / peers / pair / ping
└── tests/
    └── mesh_identity_and_transport_tests.rs # Hermetic multi-instance handshake, key exchange & transport tests
```

---

## 5. Detailed Technical Specifications

### A. Sovereign Node Identity & Private Key Seclusion (`src/mesh/identity.rs`)

Utilizes `ed25519_dalek::SigningKey` and `ed25519_dalek::VerifyingKey`:

```rust
use ed25519_dalek::{SigningKey, VerifyingKey};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeIdentity {
    pub node_id: String,           // 32-byte hex representation of Ed25519 public key
    pub node_urn: String,          // Format: "urn:baoclaw:node:<node_id>"
    pub alias: String,             // Human-readable node name (e.g., "laptop-workstation")
    pub public_key_base64: String, // Public key for exchange & display
    #[serde(skip_serializing)]
    pub secret_key_bytes: Vec<u8>, // Raw 32-byte Ed25519 secret seed (NEVER EXPOSED)
    pub created_at: u64,
}
```

- **Private Key Seclusion Guarantee**:
  - `secret_key_bytes` is annotated with `#[serde(skip_serializing)]`.
  - It is strictly forbidden from appearing in JSON-RPC, `QueryEngine` prompts, or debug logs.
  - The model only ever observes public provenance: `node_urn` and `node_alias`.

### B. Automatic Public Key Exchange & First-Encounter Consent Gate (`src/mesh/noise.rs` & `peers.rs`)

The `Noise_XX` handshake pattern transmits static public keys encrypted under ephemeral keys:

1. **Exchange Phase**:
   - Initiator transmits `e`.
   - Responder transmits `e, ee, s, es` (Responder's static public key `s_B` transmitted).
   - Initiator transmits `s, se` (Initiator's static public key `s_A` transmitted).
2. **Verification Phase**:
   - **Case 1: Pinned Peer (Known)**:
     If `s` matches the pinned public key in `PeerRegistry`, authentication succeeds instantly. Zero operator intervention.
   - **Case 2: First Encounter (New Peer)**:
     If `s` is not found in `PeerRegistry`:
     - The connection is held in `HandshakeState::PendingConsent`.
     - The daemon emits a **First-Encounter Consent Gate** request to the operator:
       ```text
       ⚠️ [YENİ DÜĞÜM / FIRST ENCOUNTER CONSENT GATE]
       Lokal ağda yeni bir BaoClaw düğümü tespit edildi:
       Düğüm: "gpu-server-01" (192.168.1.150:4242)
       Public Key: urn:baoclaw:node:7f83b165c2...
       Ed25519 Fingerprint: 7F83 B165 C28A 99D1 ...
       SAS Doğrulama Kodu: 742-109
       [Bu Düğümü Kaydet ve Eşleştir (Worker)] [Kaydet ve Eşleştir (Director)] [Reddet]
       ```
     - Operator confirms via CLI, TUI, or Gateway card.
     - Upon confirmation, `PeerRegistry::pin_peer()` **automatically saves the public key** into `~/.baoclaw/mesh_peers.json`.
     - The session transitions to `Active`.
   - **Case 3: Key Mismatch (Tamper Alert)**:
     If a peer connects claiming alias `gpu-server-01` but presents a public key different from the pinned key in `mesh_peers.json`, the connection is immediately aborted, and a security alert is raised.

### C. Cryptographic Call Attestation (`src/mesh/attestation.rs`)

To prevent agent spoofing and ensure non-repudiation of remote tool executions:

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolAttestationEnvelope {
    pub call_id: String,
    pub executing_node_urn: String,
    pub payload_hash_sha256: String,
    pub timestamp: u64,
    pub signature_base64: String, // Ed25519 signature of (call_id || executing_node_urn || payload_hash || timestamp)
}

impl ToolAttestationEnvelope {
    /// Signs a tool execution result using local private key
    pub fn sign(call_id: &str, executing_node_urn: &str, payload: &[u8], key: &SigningKey) -> Self { ... }

    /// Verifies the signature using the peer's pinned public key
    pub fn verify(&self, expected_pubkey: &VerifyingKey, payload: &[u8]) -> Result<(), SecurityError> { ... }
}
```

- If an incoming result envelope fails signature verification or the public key does not match `mesh_peers.json`, the call is aborted with `SecurityError::UntrustedNodeAttestation`.

### D. Length-Prefixed Wire Framing (`src/mesh/framing.rs`)

Uses `tokio_util::codec::LengthDelimitedCodec` over Tokio TCP streams:

```text
┌─────────────────┬─────────────────┬─────────────────┬─────────────────────────────────┐
│ Length (4B, BE) │ Stream ID (2B)  │ Frame Type (1B) │ Payload (Encrypted Ciphertext)  │
└─────────────────┴─────────────────┴─────────────────┴─────────────────────────────────┘
```

Frame Types:

- `0x01 Handshake`: Noise XX handshake messages.
- `0x02 Ping / Pong`: Heartbeat and latency telemetry.
- `0x03 EventBroadcast`: Serialized `CatalogEventEnvelope` for event bus bridging.
- `0x04 AgentMessage`: Inter-agent peer-to-peer message (Plan 23D) — **implemented as Stream `0x04` with opcodes `0x0D` `MailboxEnvelope` / `0x0E` `MailboxAck`** (store-and-forward envelope transport, revived by issue #115).
- `0x05 MetaToolRpc`: Remote tool execution request and attested result streaming.
- `0x06 ChunkStream`: Binary content-addressed deliverable chunk transfer (Plan 23E).
- `0x07 ConsentSignal`: Distributed Consent Gate approvals/denials and abort signals.

> The authoritative framing lives in `baoclaw-core/src/mesh/framing.rs`; stream IDs and frame
> opcodes are separate namespaces (e.g. Stream `0x04` carries `MailboxEnvelope`/`MailboxAck`
> opcodes, while opcode `0x04` is `EventBroadcast`).

### E. Wire-Level Extraction Defense (`src/mesh/wire_scrubber.rs`)

Outbound frames undergo high-speed pattern scrubbing using `aho_corasick::AhoCorasick` and regexes:

```rust
pub struct WireScrubber {
    patterns: aho_corasick::AhoCorasick,
    regex_set: Vec<regex::Regex>,
}

impl WireScrubber {
    /// Redacts recognized API keys, bearer tokens, and private keys from outbound buffers
    pub fn scrub_text(&self, input: &str) -> String { ... }
}
```

---

## 6. Security Invariants & Red-Team Threat Model

| Threat                                 | Mitigation                                                                                                                                             |
| :------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Agent Deception / Impersonation**    | Remote tool results require cryptographic Ed25519 signature attestation. Textual claims of authority are ignored; unverified results fail closed.      |
| **Private Key Extraction / Leaks**     | Node private keys are stored in `mesh_identity.json` (mode 0600) and NEVER exposed to LLM context windows, tool schemas, or telemetry.                 |
| **Rogue Node Injection**               | First-encounter peers are quarantined at the Consent Gate. Public keys are only pinned and saved to `mesh_peers.json` upon explicit operator approval. |
| **Public Key Tampering / MITM**        | If a peer's public key diverges from its pinned key in `mesh_peers.json`, the session fails closed immediately with `PublicKeyTamperedAlert`.          |
| **Man-in-the-Middle (MITM)**           | The Noise_XX pattern mutually authenticates static keys; untrusted keys fail session derivation immediately.                                           |
| **Credential Exfiltration in Transit** | Outbound traffic is scanned by `WireScrubber`, preventing leaked API keys or secrets from crossing host boundaries.                                    |
| **Context Poisoning via Git**          | Project-local `.baoclaw/config.json` files cannot configure `mesh.*`. Only global `~/.baoclaw/config.json` governs peers.                              |

---

## 7. Step-by-Step Implementation Tasks

### Phase 1: Core Cryptography & Attestation

- [x] Add `ed25519-dalek = "2.1"`, `curve25519-dalek = "4.1"`, `snow = "0.9"`, and `aho-corasick = "1.1"` to `baoclaw-core/Cargo.toml`.
- [x] Implement `NodeIdentity` in `src/mesh/identity.rs` using `ed25519-dalek` with private key seclusion.
- [x] Implement automatic public key exchange in `src/mesh/noise.rs` during Noise_XX handshake.
- [x] Implement First-Encounter Consent Gate in `src/mesh/peers.rs` with automatic key pinning upon operator approval.
- [x] Implement `ToolAttestationEnvelope` in `src/mesh/attestation.rs` for tool result signing and verification.
- [x] Add `MeshConfig` struct to `src/config.rs` and enforce the Plan 20E global allowlist rule.

### Phase 2: Framing & Noise XX Transport

- [x] Implement `MeshFrame` codec in `src/mesh/framing.rs` using `tokio_util::codec::LengthDelimitedCodec`.
- [x] Implement `NoiseSession` in `src/mesh/noise.rs` wrapping `snow` handshake and transport encryption.
- [x] Implement `WireScrubber` in `src/mesh/wire_scrubber.rs` for outbound secret redaction.

### Phase 3: Mesh Server, Client & Connection Pool

- [x] Implement `MeshTransportServer` bound to configured `bind_addr` and `listen_port`.
- [x] Implement `MeshClient` with exponential backoff connection pooling and automatic reconnect.
- [x] Integrate startup initialization in `src/startup.rs`.

### Phase 4: CLI, Node Lifecycle Management & IPC Surface

- [x] Add CLI commands:
  - `baoclaw mesh id`: Show sovereign node identity, URN, alias, public key.
  - `baoclaw mesh status`: Show transport status, listener address, active sessions, and peer counts.
  - `baoclaw mesh pending`: List connection requests quarantined at the Consent Gate.
  - `baoclaw mesh approve <pin|urn|alias> [--tier <tier>]`: Approve candidate peer into mesh.
  - `baoclaw mesh reject <pin|urn|alias>`: Reject and drop candidate peer connection.
  - `baoclaw mesh peers [options]`: List peers with `--approved`, `--blocked`, and `--tier <tier>` filtering.
  - `baoclaw mesh approved`: Shorthand to list approved/active peers.
  - `baoclaw mesh blocked`: Shorthand to list revoked/blocked peers.
  - `baoclaw mesh block <alias|urn|id>`: Revoke trust, sever active TCP session, and fail subsequent handshakes closed.
  - `baoclaw mesh unblock <alias|urn|id> [--tier <tier>]`: Restore trust tier and allow reconnection.
  - `baoclaw mesh set-tier <alias|urn|id> <tier>`: Update peer trust tier (`admin`, `director`, `worker`, `observer`).
  - `baoclaw mesh remove <alias|urn|id>`: Unpin peer from registry (next encounter requires Consent Gate).
  - `baoclaw mesh pair <endpoint>`: Outbound Noise XX handshake pairing.
- [x] Expose JSON-RPC IPC endpoints:
  - `mesh.status` / `meshStatus`
  - `mesh.peers` / `meshPeers` (with optional `filter` and `tier`)
  - `mesh.pending` / `meshPending`
  - `mesh.pair` / `meshPair`
  - `mesh.approve_consent` / `meshApproveConsent`
  - `mesh.reject_consent` / `meshRejectConsent`
  - `mesh.block` / `meshBlock`
  - `mesh.unblock` / `meshUnblock`
  - `mesh.remove_peer` / `meshRemovePeer`
  - `mesh.set_tier` / `meshSetTier`
- [x] Daemon Integration: CLI commands query live running daemon via IPC, or fall back to offline direct file manipulation.
- [x] Bidirectional Handshake Confirmation: Server acknowledges mutual authentication with `ConsentSignal` (`PENDING_CONSENT` or `ESTABLISHED`) or `Error` frame (`Peer '...' is blocked/untrusted`).

---

## 8. Testing & Verification

1. **Automatic Public Key Exchange Integration Test**: Spin up Node A and Node B; initiate handshake; verify both exchange static public keys over the wire without manual key entry.
2. **First-Encounter Consent Gate & Auto-Pinning Test**: Verify that when Node A connects to Node B for the first time, Node B suspends the session, prompts operator via Consent Gate, and upon `Allow`, automatically pins Node A's public key in `mesh_peers.json`.
3. **Zero-Touch Reconnection Test**: Restart Node A; verify Node B automatically accepts the reconnecting session without prompting the operator.
4. **Key Tamper Rejection Test**: Connect a mock rogue node claiming Node A's alias but with a different public key; verify connection is aborted with `SecurityError::PublicKeyMismatch`.
5. **Private Key Seclusion Verification**: Assert that serializing `NodeIdentity` produces zero private key bytes in JSON representation.

---

## 9. Implementation Log

| Date           | Phase / Milestone                       | Status    | Key Deliverables & Notes                                                                                                                                                                                                                                                                                                                                        |
| :------------- | :-------------------------------------- | :-------- | :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **2026-10-12** | **Phase 1: Cryptography & Attestation** | Completed | Added `ed25519-dalek`, `snow`, `aho-corasick` to `Cargo.toml`. Implemented `NodeIdentity` with private key seclusion (mode 0600, `#[serde(skip_serializing)]`), `ToolAttestationEnvelope` with Ed25519 signing and verification, and typed `MeshConfig` in `config.rs` guarded against untrusted workspace override.                                            |
| **2026-10-12** | **Phase 2: Framing & Noise Transport**  | Completed | Implemented `MeshFrameCodec` (16MB ceiling, length-prefixed, 9 frame types), `NoiseSession` with `Noise_XX_25519_ChaChaPoly_BLAKE2s` handshake and transport encryption, SAS PIN calculation (`compute_sas_code`), and `WireScrubber` secret redaction.                                                                                                         |
| **2026-10-12** | **Phase 3: Server & Client**            | Completed | Implemented async `MeshTransportServer` bound to TCP, `MeshClient` initiator, and wired startup initialization into `startup.rs` and `assemble_shared_state`.                                                                                                                                                                                                   |
| **2026-10-12** | **Phase 4: Node Lifecycle & CLI**       | Completed | Implemented `baoclaw mesh` CLI suite (`id`, `status`, `pending`, `approve`, `reject`, `peers`, `approved`, `blocked`, `block`, `unblock`, `set-tier`, `remove`, `pair`) with dual-mode daemon IPC and offline fallback to `mesh_peers.json`. Exposed JSON-RPC routes (`meshPending`, `meshBlock`, `meshUnblock`, `meshRemovePeer`, `meshSetTier`, `meshPeers`). |
| **2026-10-12** | **Security Invariants & Tests**         | Completed | Enforced bidirectional handshake confirmation (`ConsentSignal` vs `Error`), immediate active session severance on block, fail-closed reconnection for blocked peers, and added hermetic end-to-end integration tests in `tests/mesh_identity_and_transport_tests.rs`. Added `.baoclaw/skills/fleet-mesh/SKILL.md` and updated `docs/INTERNALS.md`.              |

---

## See also

- [Plan 17: Live Daemon Internal Cross-Workspace Event Bus & IPC Broadcast](2026-10-07-fleet-evolution-17-cross-workspace-ipc-event-bus.md)
- [Plan 20B: Config Schema Typing & Operational Knobs](2026-10-07-config-evolution-20b-schema-typing-and-knobs.md)
- [Plan 23B: Local Network Zero-Conf Peer Discovery & Pairing Protocol](2026-10-12-fleet-mesh-23b-lan-discovery-and-pairing.md)
- [Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Federated Meta-Tools](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)

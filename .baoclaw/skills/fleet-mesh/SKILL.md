---
name: fleet-mesh
description: Operate and manage the BaoClaw Distributed Fleet Mesh, sovereign node identities, trust handshakes, Consent Gate pinning, and peer lifecycle.
---

# BaoClaw Distributed Fleet Mesh (`fleet-mesh`)

This skill teaches the model and operator how to inspect, configure, and manage sovereign nodes across the BaoClaw Distributed Fleet Mesh. It establishes the operational doctrine for zero-trust node pairing, First-Encounter Consent Gate validation, cryptographic call attestation, and peer lifecycle operations.

---

## 1. Architectural Philosophy: Zero-Trust Sovereign Nodes

In a distributed BaoClaw fleet connecting physical machines (developer workstations, remote build servers, GPU boxes, cloud instances):

1. **Every Node is Sovereign**: Each daemon maintains its own Ed25519 identity keypair in `~/.baoclaw/mesh_identity.json` (mode `0600`). Daemons are addressed by immutable cryptographic URNs (`urn:baoclaw:node:<hex_public_key>`) and human aliases.
2. **Private Key Seclusion Invariant**: A node's private key NEVER enters LLM context windows, prompt templates, tool schemas, or telemetry streams. Cryptographic operations (signing, handshake, attestation) occur strictly inside compiled core binaries.
3. **First-Encounter Consent Gate (Rıza Kapısı)**: Nodes exchanging public keys for the first time are quarantined in `PendingConsent` until the operator explicitly verifies the Short Authentication String (SAS PIN) and approves pairing.
4. **Zero-Touch Reconnection**: Once approved, public keys are pinned into `~/.baoclaw/mesh_peers.json`. All subsequent connections re-authenticate automatically without prompting the operator.
5. **Fail-Closed on Tamper or Block**: Any key alteration or connection from an `untrusted` / blocked peer fails closed immediately.

---

## 2. Daemon CLI Operations: `baoclaw mesh`

The operator and agent can inspect and govern the local mesh via the `baoclaw mesh` subcommand suite:

### A. Local Node Identity & Status

- **`baoclaw mesh id`**: Prints the local sovereign node URN, 64-character hex ID, human alias, Base64 public key, and creation timestamp.
- **`baoclaw mesh status`**: Checks whether mesh networking is enabled, active listener port, count of active TCP sessions, quarantined pending requests, and pinned peers. Queries the live running daemon over IPC, falling back to disk if offline.

### B. Zero-Conf LAN Discovery & First-Encounter Pairing

- **`baoclaw mesh scan`**: Scans the local network for active BaoClaw fleet nodes discovered via mDNS (`_baoclaw-mesh._tcp.local.`) or signed UDP multicast fallback (`239.255.42.99:53535`). Displays node aliases, endpoints, hardware/toolchain capabilities (`cuda`, `docker`, `rust`), and pairing status (`[quarantined/unapproved]`, `[pinned]`, or `[blocked]`).
- **`baoclaw mesh pending`**: Lists all incoming connection requests suspended at the Consent Gate awaiting operator authorization, displaying node alias, URN, remote IP, and 6-digit SAS PIN (e.g. `742-109`).
- **`baoclaw mesh approve <pin|urn|alias> [--tier <tier>]`**: Authorizes a candidate peer. Can be approved using either the 6-digit SAS PIN or node identifier. Automatically pins the remote public key into `mesh_peers.json` and transitions the connection to active transport.
- **`baoclaw mesh reject <pin|urn|alias>`**: Explicitly drops and rejects a candidate node.
- **`baoclaw mesh pair <endpoint|alias>`**: Initiates an outbound Noise XX handshake with a remote node by address (`host:port`) or discovered alias (`desktop-gpu`). Unknown peers trigger the Consent Gate; already-pinned peers authenticate and connect zero-touch.

### C. Peer Inspection & Filtering

- **`baoclaw mesh peers [--approved|--blocked|--tier <tier>]`**: Lists registered peers with optional filters.
- **`baoclaw mesh approved`**: Convenience shorthand listing only trusted, active peers.
- **`baoclaw mesh blocked`**: Convenience shorthand listing only revoked/blocked peers.

### D. Lifecycle & Access Control Mutations

- **`baoclaw mesh block <alias|urn|id>`**: Immediately marks the peer as `untrusted` in `mesh_peers.json` AND **severs any active in-flight TCP sessions**. Future reconnect attempts fail closed.
- **`baoclaw mesh unblock <alias|urn|id> [--tier <tier>]`**: Restores an untrusted peer back to an authorized trust tier (`worker` by default).
- **`baoclaw mesh set-tier <alias|urn|id> <tier>`**: Modifies the trust tier of an existing peer.
- **`baoclaw mesh remove <alias|urn|id>`**: Unpins the peer from the registry. The next encounter will require operator Consent Gate approval again.

---

## 3. Trust Tiers & Least-Privilege Access

Mesh permissions are strictly governed by the assigned `TrustTier`:

| Trust Tier      | Privileges & Boundaries                                                                     |
| :-------------- | :------------------------------------------------------------------------------------------ |
| **`Admin`**     | Full fleet management: peer pairing, configuration adjustments, root DAG orchestration.     |
| **`Director`**  | Can orchestrate multi-agent teams and dispatch task DAG waves across fleet nodes.           |
| **`Worker`**    | Default paired tier. Can execute assigned sub-agent tool tasks on local project workspaces. |
| **`Observer`**  | Read-only telemetry, metric streaming, and fleet event bus observation. No mutating tools.  |
| **`Untrusted`** | Revoked or quarantined. All inbound frames and connection attempts fail closed immediately. |

---

## 4. Cryptographic Call Attestation & Anti-Deception

When agents interact across physical nodes:

1. **No Blind Trust**: Claims of remote authority or tool results are never accepted from raw text alone.
2. **`ToolAttestationEnvelope`**: Outbound remote tool execution results are cryptographically signed using the executing host's Ed25519 private key:
   - Signed fields: `call_id`, `executing_node_urn`, `payload_hash_sha256`, `timestamp`.
   - The receiving daemon verifies the signature against the pinned verifying key in `mesh_peers.json` within allowable clock drift (<=300s).
3. **Locality Metadata**: Inbound calls are stamped with locality (`local` vs `remote`) and remote origin URN so downstream agents understand execution context without exposing cryptographic secrets.

---

## 5. Transport Security & Extraction Protection

1. **Noise XX Handshake (`Noise_XX_25519_ChaChaPoly_BLAKE2s`)**:
   - Mutually authenticates static public keys.
   - Negotiates ephemeral session keys with forward secrecy.
   - Authenticated ChaCha20-Poly1305 encryption on all multiplexed streams.
2. **Wire-Level Extraction Defense (`WireScrubber`)**:
   - All outbound packets pass through high-speed Aho-Corasick and regex scanners before transmission.
   - Automatically redacts API keys (`sk-*`, `ghp_*`), authorization bearer tokens, PEM private keys, and `.env` credentials with `[REDACTED_SECRET]`.
3. **Config Isolation Rule**:
   - `mesh.*` configuration can ONLY be set in global `~/.baoclaw/config.json`.
   - Untrusted repository workspace configs (`<cwd>/.baoclaw/config.json`) are strictly blocked from altering mesh settings or trust tiers.

---

## 6. Distributed Fleet Event Bus Bridge & Reactive Federation

The Fleet Event Bus connects sovereign daemons across network boundaries:

1. **Multiplexed Wire Tunneling (`EVENT_BUS_STREAM_ID = 0x03`)**:
   - Event broadcast and state synchronization traffic flows over logical stream `0x03` on established Noise XX transport connections.
   - Encrypted with ChaCha20-Poly1305 AEAD; multiplexed alongside control and RPC frames without opening additional firewall ports.
2. **Broadcast Storm & Loop Suppression**:
   - **Anti-Echo**: Origin URN is stamped on all outbound events (`origin_node = urn:baoclaw:node:<hex>`). Daemons drop incoming events originating from themselves.
   - **Hop Ceiling (`MAX_HOPS = 3`)**: Multi-hop forwarded events increment `hop_count`; dropped if `>= 3` to prevent routing loops in meshed topologies.
   - **LRU Dedup Ring Buffer (`DedupRingBuffer`)**: 4,096-entry ring buffer tracks `(origin_node, seq)` coordinates to filter out multi-path duplicates with O(1) latency.
3. **Selective Subscription Filters (`MeshSubscriptionFilter`)**:
   - Daemons negotiate subscription criteria during handshake (`0x0A`), filtering by project slug, category (`artifact`, `decision`, `schema`), and URN prefixes to minimize bandwidth.
4. **Strict Zero-Disk-Write Invariant**:
   - Remote events ingested via `publish_foreign` trigger in-memory foreign cache eviction and reactive freshness projection invalidation in `FederatedCatalog` — never writing to or modifying local catalog files on disk.
5. **Partition Recovery & Catch-Up Sync (`EventCatchupSync`)**:
   - Peer sequence high-water marks (`last_seen_seq`) are persisted in `mesh_peers.json`.
   - On reconnection after network splits, nodes exchange `EventSyncRequest` (`0x0B`) and `EventSyncResponse` (`0x0C`) to replay missed events from circular history buffers without full catalog resync.
6. **Live Visibility & Telemetry**:
   - Operators inspect event bridge health via `baoclaw mesh status`, which displays active bridge peer count, forwarded events, and received events.

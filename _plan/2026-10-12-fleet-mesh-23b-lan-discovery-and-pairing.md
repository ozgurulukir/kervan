# Plan 23B: Local Network Zero-Conf Peer Discovery & Pairing Protocol

> **Scope**: Implement automatic, zero-configuration local area network (LAN) instance discovery for `baoclaw-core` daemons using the mature `mdns-sd` open-source crate (RFC 6762 / 6763 DNS-SD) with signed UDP multicast fallback, combined with automatic public key exchange and an interactive operator Consent Gate (Rıza Kapısı) on first encounter. Enables peer daemons across the same Wi-Fi, Ethernet subnet, or Tailscale network to detect each other and pin public keys into `mesh_peers.json` without manual IP or key entry, while enforcing strict zero-trust security.  
> **Target Date**: 2026-10-12  
> **Status**: Completed  
> **Depends on**: Plan 23A (Cryptographic Node Identity & Mesh Transport)  
> **Blocks**: Plan 23C (Event Bus Bridge), Plan 23D (Remote Team Dispatch), Plan 23E (CAS Sync & Federated Search)

---

## 1. Executive Summary

In distributed development environments, physical and virtual machines constantly shift network configurations (e.g., dynamic DHCP addresses on Wi-Fi, laptops switching between home and office, ephemeral container IPs). Requiring operators to manually track, configure, and maintain static IP addresses and 64-character public keys in configuration files is error-prone, fragile, and directly opposes BaoClaw's autonomous philosophy.

Plan 23B equips BaoClaw with **Zero-Configuration LAN Peer Discovery & Automatic Key Exchange**:

1. **Battle-Tested `mdns-sd` Integration**: Adopts the popular, pure-Rust `mdns-sd` crate (`v0.13`) for DNS-SD service registration (`_baoclaw-mesh._tcp.local`) and continuous service browsing. It operates asynchronously within Tokio with **zero external system daemon dependencies** (no Avahi, systemd-resolved, or Bonjour required) across Linux, macOS, and Windows.
2. **Automatic Public Key Exchange**: Discovery announcements (and fallback UDP beacons on `239.255.42.99:53535`) automatically broadcast the node's Ed25519 public key (`node_id`), human alias, TCP mesh listen port, hardware/toolchain capabilities (`linux-x86_64`, `cuda-12`, `heavy-builder`), and an attestation signature.
3. **First-Encounter Consent Gate (İlk Karşılaşma Rıza Kapısı)**:
   - When an un-pinned peer is discovered, it is placed in a quarantined `Discovered` state.
   - The daemon automatically surfaces an interactive **Consent Gate card** to the human operator via Home Base TUI, Telegram, Web Gateway, or CLI:
     ```text
     ⚠️ [YENİ DÜĞÜM / FIRST ENCOUNTER CONSENT GATE]
     Lokal ağda yeni bir BaoClaw düğümü tespit edildi:
     Düğüm Alias: "gpu-server-01" (192.168.1.150:4242)
     Public Key: urn:baoclaw:node:7f83b165c2...
     Yetenekler: [linux-x86_64, cuda-12, docker]
     Güvenlik Kodu (SAS PIN): 742-109
     [Bu Düğümü Kaydet ve Eşleştir (Worker)] [Kaydet ve Eşleştir (Director)] [Reddet]
     ```
4. **Automated Key Pinning to `mesh_peers.json`**:
   - Once the operator grants consent (verifying the 6-digit SAS PIN), the peer's public key, endpoint, and assigned `TrustTier` are **automatically saved and pinned** into `~/.baoclaw/mesh_peers.json`. Zero manual copy-pasting of cryptographic keys!
5. **Zero-Touch Future Reconnection**:
   - In all future sessions (reboots, network switches), the discovery engine matches the announced public key against `mesh_peers.json`. Because the peer is already trusted, the encrypted Noise XX session connects **automatically in the background** without prompting the operator.
6. **Information Extraction Defense**: Discovery beacons broadcast strictly non-sensitive capability tags and public identities. Local workspace paths, active branch names, repository URLs, and credentials are strictly excluded from network broadcasts.

---

## 2. Goals and Non-goals

### Goals

1. **Standard DNS-SD Discovery via `mdns-sd`**: Native, standard service discovery broadcasting `_baoclaw-mesh._tcp.local` with rich TXT records.
2. **Automatic Public Key Transmission**: Exchange public keys automatically during discovery without requiring manual key generation or terminal copying.
3. **First-Encounter Consent Gate**: Quarantine un-pinned peers until the operator approves pairing via the Consent Gate.
4. **Automated Key Pinning**: Automatically persist approved public keys directly into `~/.baoclaw/mesh_peers.json`.
5. **Zero-Touch Reconnection**: Instantly re-establish encrypted sessions with known peers upon LAN discovery without human intervention.
6. **Information Extraction Containment**: Guard discovery payloads against data leakage; only public capabilities and fingerprints are broadcast.

### Non-goals

- Wide-area internet-scale DHT or WAN hole-punching (wide-area connection relies on Tailscale, WireGuard, or static DNS/IP endpoints configured in Plan 23A).
- Transmitting file deliverables or heavy payloads over mDNS/UDP (reserved strictly for discovery announcements).

---

## 3. Architecture & Data Flow

```text
┌─────────────────────────────────────────────────────────────────────────────────┐
│ Local Subnet / Wi-Fi / Tailscale LAN                                            │
│                                                                                 │
│   Node A (Laptop Home Base)                       Node B (Desktop GPU Worker)   │
│   Alias: "laptop-aristo"                          Alias: "gpu-server-01"        │
│   Bind: 192.168.1.45:4242                         Bind: 192.168.1.150:4242      │
│                                                                                 │
│   ┌───────────────────────────┐                   ┌───────────────────────────┐ │
│   │ mdns-sd Service Daemon    │                   │ mdns-sd Service Daemon    │ │
│   │ - ServiceDaemon::new()    │                   │ - ServiceDaemon::new()    │ │
│   │ - Browse _baoclaw-mesh    │                   │ - Register ServiceInfo    │ │
│   └─────────────┬─────────────┘                   └─────────────┬─────────────┘ │
│                 │                                               │               │
│                 │   mDNS Query: _baoclaw-mesh._tcp.local        │               │
│                 ├───►───►───►───►───►───►───►───►───►───►───────┤               │
│                 │                                               │               │
│                 │   mDNS Response: gpu-server-01.local:4242     │               │
│                 │   TXT: [pubkey, sig, caps=gpu,cuda-12,linux]  │               │
│                 ◄───◄───◄───◄───◄───◄───◄───◄───◄───◄───────────┤               │
│                 │                                               │               │
│                 ▼                                               ▼               │
│       Is Peer in mesh_peers.json?                     Is Peer in mesh_peers.json?│
│       ├── YES: Auto-Connect (Zero-Touch)              ├── YES: Auto-Connect     │
│       └── NO (First Encounter):                       └── NO (First Encounter): │
│           │                                               │                     │
│           ▼                                               ▼                     │
│   ┌───────────────────────────┐                   ┌───────────────────────────┐ │
│   │ First Encounter Gate      │                   │ First Encounter Gate      │ │
│   │ [Consent Gate Prompt]     │                   │ [Consent Gate Prompt]     │ │
│   │ SAS PIN: 742-109          │                   │ SAS PIN: 742-109          │ │
│   │ Operator Approves         │                   │ Operator Approves         │ │
│   └─────────────┬─────────────┘                   └─────────────┬─────────────┘ │
│                 │                                               │               │
│                 ▼                                               ▼               │
│       AUTOMATICALLY PIN & SAVE                        AUTOMATICALLY PIN & SAVE  │
│       to ~/.baoclaw/mesh_peers.json                   to ~/.baoclaw/mesh_peers.json
│                 │                                               │               │
│                 ▼                                               ▼               │
│   ┌───────────────────────────────────────────────────────────────────────────┐ │
│   │ Automated Encrypted Noise XX Mesh Session Established                     │ │
│   └───────────────────────────────────────────────────────────────────────────┘ │
└─────────────────────────────────────────────────────────────────────────────────┘
```

---

## 4. Touch Surface & Semantic Grouping

```text
baoclaw-core/
├── Cargo.toml                            # Add mdns-sd = "0.13"
├── src/
│   ├── config.rs                         # Add discovery knobs: discovery_mode, multicast_addr
│   ├── mesh/
│   │   ├── mod.rs                        # Expose discovery status in MeshStatus
│   │   ├── discovery.rs                  # mdns-sd service registrant & browser task
│   │   ├── beacon.rs                     # Signed UDP multicast fallback & TXT payload serializer
│   │   ├── pairing.rs                    # PairingStateMachine: SAS PIN & First-Encounter Consent Gate
│   │   └── peers.rs                      # Integrate automatic key pinning with PeerRegistry
│   ├── startup.rs                        # Spawn mdns-sd service daemon if discovery enabled
│   └── main.rs                           # CLI commands: baoclaw mesh scan / pair / approve
└── tests/
    └── mesh_lan_discovery_tests.rs       # Hermetic multi-instance mdns-sd discovery and pairing tests
```

---

## 5. Detailed Technical Specifications

### A. Automatic Discovery & Key Exchange via `mdns-sd` (`src/mesh/discovery.rs`)

```rust
use mdns_sd::{ServiceDaemon, ServiceInfo};

pub const MESH_SERVICE_TYPE: &str = "_baoclaw-mesh._tcp.local.";

pub struct MeshMdnsDiscovery {
    daemon: ServiceDaemon,
    service_type: String,
}

impl MeshMdnsDiscovery {
    pub fn new() -> Result<Self, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        Ok(Self {
            daemon,
            service_type: MESH_SERVICE_TYPE.to_string(),
        })
    }

    /// Registers the local node's service, automatically broadcasting its public key
    pub fn register_service(
        &self,
        node_id: &str,
        alias: &str,
        port: u16,
        caps: &[String],
        signature_b64: &str,
    ) -> Result<(), mdns_sd::Error> {
        let instance_name = format!("{}_{}", alias, &node_id[..8]);
        let mut properties = std::collections::HashMap::new();
        // Public key is automatically announced
        properties.insert("node_id".to_string(), node_id.to_string());
        properties.insert("caps".to_string(), caps.join(","));
        properties.insert("sig".to_string(), signature_b64.to_string());

        let my_service = ServiceInfo::new(
            MESH_SERVICE_TYPE,
            &instance_name,
            &format!("{}.local.", alias),
            "",
            port,
            properties,
        )?;
        self.daemon.register(my_service)?;
        Ok(())
    }
}
```

### B. First-Encounter Consent Gate & Auto-Pinning (`src/mesh/pairing.rs`)

When an announcement arrives:

1. **Known Check**: `PeerRegistry::is_pinned(&node_id)`.
   - If `true`: Trigger background connect to `ip:port` over Noise XX transport.
2. **First Encounter**: If `false`:
   - Compute Short Authentication String (SAS PIN):
     `PIN = (HKDF-Extract(KeyA || KeyB || NonceA || NonceB) % 1_000_000)`.
   - Raise Consent Gate event:
     ```rust
     pub struct FirstEncounterConsentRequest {
         pub node_id: String,
         pub node_urn: String,
         pub alias: String,
         pub endpoint: String,
         pub capabilities: Vec<String>,
         pub sas_pin: String,
     }
     ```
3. **Operator Approval & Auto-Save**:
   - Operator clicks `[Approve as Worker]` or runs `baoclaw mesh approve <node_id> --pin <pin> --tier Worker`.
   - The daemon immediately executes:
     ```rust
     peer_registry.pin_peer(MeshPeer {
         node_id,
         alias,
         public_key,
         known_endpoints: vec![endpoint],
         trust_tier: selected_tier,
         allowed_projects: vec!["*".to_string()],
         pinned_at: now,
         last_seen: now,
     }).await?;
     ```
   - Public key is written to `~/.baoclaw/mesh_peers.json`.
   - The connection transitions to `Active`.

---

## 6. Security Invariants & Red-Team Threat Model

| Threat                              | Mitigation                                                                                                                                      |
| :---------------------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------- |
| **Rogue Wi-Fi Device Access**       | Automatic discovery broadcasts public keys, but grants **zero execution privilege** until the operator passes the First-Encounter Consent Gate. |
| **DNS-SD Spoofing & Impersonation** | Beacons are signed with Ed25519. An attacker cannot impersonate an existing paired node without the private key.                                |
| **Metadata / Path Extraction**      | Beacons only transmit standardized capability tags; internal filesystem paths and project names are never broadcast.                            |
| **Manual Key Entry Errors**         | Automated key exchange eliminates typos and corrupted copy-pastes; SAS PIN confirms mutual identity.                                            |
| **Replay Attacks**                  | Rolling 30-second timestamp freshness window combined with random nonces.                                                                       |
| **Stealth Environments**            | Operators can set `mesh.discovery_mode = "passive"` (listen only) or `"disabled"`.                                                              |

---

## 7. Step-by-Step Implementation Tasks

### Phase 1: Dependencies & `mdns-sd` Integration

- [x] Add `mdns-sd = "0.13"` and `socket2 = "0.5"` to `baoclaw-core/Cargo.toml`.
- [x] Implement `DiscoveryBeaconPayload` and `MulticastBeaconChannel` in `src/mesh/beacon.rs`.
- [x] Implement `MeshDiscoveryManager` in `src/mesh/discovery.rs` wrapping `ServiceDaemon` with automatic interface binding (`enable_addr_auto()`).
- [x] Implement service registration with automatic public key and capability broadcasting in TXT properties.
- [x] Implement service browsing background task listening to `ServiceEvent::ServiceResolved`.
- [x] Implement UDP multicast fallback loop on `239.255.42.99:53535`.

### Phase 2: First-Encounter Consent Gate & Auto-Pinning

- [x] Implement `FirstEncounterConsentRequest`, `DiscoveredPeer`, `detect_system_capabilities`, and `PairingState` in `src/mesh/pairing.rs`.
- [x] Implement SAS PIN derivation (`compute_sas_code`) in `src/mesh/noise.rs`.
- [x] Implement `PeerRegistry::pin_peer()` to automatically serialize and persist approved public keys into `mesh_peers.json`.
- [x] Integrate zero-touch background reconnection for already-pinned peers upon LAN discovery.

### Phase 3: CLI, TUI & Gateway Integration

- [x] Add CLI commands: `baoclaw mesh scan`, `baoclaw mesh pair <endpoint|alias>`, alias resolution, and discovery telemetry in `baoclaw mesh status`.
- [x] Wire `meshScan` JSON-RPC IPC method in router and shared client.
- [x] Document zero-conf discovery workflows in `docs/INTERNALS.md` and `.baoclaw/skills/fleet-mesh/SKILL.md`.

---

## 8. Testing & Verification

1. **Automatic Public Key Discovery Test**: Spin up Node A and Node B; verify Node A receives Node B's public key automatically via `mdns-sd`.
2. **First-Encounter Consent Gate Test**: Verify that discovering an unknown peer creates a `PendingConsent` gate and does NOT establish an active session until approved.
3. **Auto-Pinning Persistence Test**: Approve pairing; assert that `mesh_peers.json` contains Node B's public key and endpoint.
4. **Zero-Touch Reconnection Test**: Stop Node B and restart it; verify Node A re-establishes connection automatically without raising a Consent Gate prompt.
5. **Hermetic Integration Suite**: `tests/mesh_lan_discovery_tests.rs` covers beacon signatures, replay protection, pairing state resolution, Consent Gate quarantine, and background zero-touch auto-reconnection.

---

## 9. Implementation Log (2026-10-12)

- **Crate Dependencies (`baoclaw-core/Cargo.toml`)**:
  - Integrated `mdns-sd = "0.13"` (pure-Rust RFC 6762 / 6763 DNS-SD with zero daemon dependencies) and `socket2 = "0.5"` (for cross-platform multicast socket binding with `SO_REUSEADDR`/`SO_REUSEPORT`).
- **Configuration Engine (`baoclaw-core/src/config.rs`)**:
  - Added `discovery_enabled` (bool), `discovery_mode` (`active`, `passive`, or `disabled`), `capabilities` (custom list), `multicast_enabled` (bool), and `multicast_addr` (default `239.255.42.99:53535`) to `MeshConfig`.
- **Signed Beacons & Multicast Channel (`baoclaw-core/src/mesh/beacon.rs`)**:
  - Implemented `DiscoveryBeaconPayload` carrying Ed25519 signature over canonical beacon data with 60-second freshness window to reject replay and clock skew.
  - Implemented `MulticastBeaconChannel` with Tokio UDP socket for fallback broadcast and reception.
- **Pairing State & Capability Detection (`baoclaw-core/src/mesh/pairing.rs`)**:
  - Implemented `DiscoveredPeer`, `FirstEncounterConsentRequest`, and `detect_system_capabilities` (detecting OS/arch, Cargo/Rust, Docker, CUDA/GPU).
  - Implemented thread-safe `PairingState` cache for in-memory tracking, alias lookup, prefix lookup, and TTL pruning.
- **LAN Discovery Engine (`baoclaw-core/src/mesh/discovery.rs`)**:
  - Implemented `MeshDiscoveryManager` running mDNS registration (`_baoclaw-mesh._tcp.local.`), background browsing, signature validation, zero-touch auto-reconnection for known peers, and Consent Gate quarantine for first-encounter peers.
- **IPC & CLI Integration (`baoclaw-core/src/main.rs`, `router.rs`, `shared_client/`)**:
  - Added `meshScan` JSON-RPC method.
  - Implemented `baoclaw mesh scan` displaying discovered nodes, addresses, capabilities, and status.
  - Upgraded `baoclaw mesh pair <endpoint|alias>` to resolve discovered aliases directly.
  - Updated `baoclaw mesh status` to report discovery status and discovered peer count.
- **Hermetic Integration Tests (`baoclaw-core/tests/mesh_lan_discovery_tests.rs`)**:
  - Added 6 hermetic tests covering beacon signature & replay detection, pairing state & alias resolution, first-encounter Consent Gate transition, zero-touch auto-reconnect, blocked peer isolation, and SAS PIN generation.
- **Documentation & Skills**:
  - Added Section 13.6 to `docs/INTERNALS.md`.
  - Updated `.baoclaw/skills/fleet-mesh/SKILL.md` with `mesh scan` and zero-conf pairing commands.
  - Updated `_plan/INDEX.md` marking Plan 23B completed.
- **Code Audit & Hardening (2026-10-12)**:
  - **mDNS Background Refresh Loop**: Implemented periodic mDNS re-registration (every 30 seconds) in `MeshDiscoveryManager` so running nodes continuously broadcast fresh timestamped signatures, preventing new network joiners from failing verification on stale TXT records.
  - **DNS-SD Caching Tolerance & Loopback Fallback**: Set verification skew allowance to 120 seconds in `handle_resolved_service` to accommodate DNS cache TTLs, and added loopback address fallback when non-loopback interfaces are unavailable.
  - **Multicast Loopback Support**: Configured `socket2_sock.set_multicast_loop_v4(true)` ensuring multi-instance development and containerized bridges on the same host receive UDP multicast beacons.
  - **Symmetric Auto-Connect Tie-Breaking**: Added deterministic tie-breaking delay (`id.node_id > n_id`) in `process_discovered_peer` to avoid race conditions and duplicate concurrent TCP connection attempts when both peers detect each other on LAN simultaneously.
  - **Endpoint Recency Ordering**: Prioritized newly observed endpoints at the front (index 0) of `DiscoveredPeer::endpoints`.

---

## See also

- [Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport](2026-10-12-fleet-mesh-23a-identity-and-transport.md)
- [Plan 23C: Distributed Fleet Event Bus Bridge & Reactive State Federation](2026-10-12-fleet-mesh-23c-distributed-event-bus-bridge.md)
- [Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Federated Meta-Tools](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)

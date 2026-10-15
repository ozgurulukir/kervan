# Plan 23: Multi-Host Distributed Core & Inter-Daemon Fleet Mesh

> **Scope**: Establish a secure, high-performance inter-daemon network mesh connecting independent `baoclaw-core` daemon instances across multiple physical machines, local area networks (LAN), cloud VMs, and isolated container environments. Bridges local event buses, enables automatic zero-conf local peer discovery, enables cross-node agent-to-agent communication, surfaces remote capabilities as first-class Federated Meta-Tools with cognitive model teachings, enforces operator consent gates, guarantees extraction/exfiltration protection, prevents agent deception via cryptographic provenance (public key attestation without private key leakage), executes distributed DAG waves with hardware capability routing, and powers fleet-wide content-addressed artifact synchronization and federated cognitive search.  
> **Target Date**: Phase 5 Master Architecture (2026-10-14 – 2026-10-18)  
> **Status**: Active Master Plan (Decomposed into Plans 23A – 23E)  
> **Depends on**: Plan 16 (Federated Catalog & Cross-Project URNs), Plan 17 (Fleet Event Bus), Plan 20B–20E (Typed Config & Scoping), Plan 21 (Fleet Hybrid Search), Plan 22 (Unified Search Tool)  
> **Blocks**: Multi-Cluster Autonomous Cloud Orchestration

---

## 1. Executive Summary

While Phase 4 established BaoClaw as an unshakeable local multi-project orchestrator on a single machine (where one `baoclaw-core` daemon manages Home Base and multiple project cartridges via in-memory broadcast and shared SQLite databases), the next revolutionary horizon is **Distributed Multi-Host Operation (Phase 5)**.

Modern software engineering workflows frequently span multiple physical and virtual environments:

- A developer runs BaoClaw Home Base as a personal assistant on a local workstation or laptop (macOS / Linux desktop).
- Heavy code compilation, test matrix execution, and benchmarks occur on dedicated multi-core Linux build servers.
- AI model training, embeddings, vision tasks, and fine-tuning execute on remote GPU instances.
- Ephemeral microservices and test sandboxes run in Docker containers or remote cloud VMs.
- Multiple developers or devices collaborate across the same local office/home Wi-Fi or virtual private network (Tailscale).

Plan 23 elevates BaoClaw from a single-machine daemon into a **Distributed Fleet Mesh**:

1. **Battle-Tested Ready-Made Libraries**: Adopts standard, audited open-source Rust crates: `mdns-sd` for zero-conf LAN discovery, `snow` for the Noise Protocol Framework (Noise_XX / ChaCha20-Poly1305), `ed25519-dalek` for cryptographic signing, and `tokio-util` for asynchronous framing.
2. **Zero-Trust Sovereign Node Identity & Transport (Plan 23A)**: Ed25519 cryptographic keypairs per node, immutable URNs (`urn:baoclaw:node:<fingerprint>`), and multiplexed encrypted transport over TCP using Noise_XX.
3. **Local Area Network (LAN) Zero-Conf Discovery & Pairing (Plan 23B)**: Automatic peer discovery across local subnets using `mdns-sd` (RFC 6762 / 6763 DNS-SD) and signed UDP multicast beacons, paired with a human-in-the-loop Short Authentication String (SAS) 6-digit PIN verification ceremony.
4. **Distributed Fleet Event Bus Bridge (Plan 23C)**: Transparent cross-host bridging of the in-memory Tokio broadcast event bus (Plan 17) with anti-echo loop prevention, dynamic subscription filters, and zero-disk-write isolation for foreign projects.
5. **Cross-Box Inter-Agent Messaging & Distributed DAGs (Plan 23D)**: Capability-aware DAG scheduling (`DagScheduler`) combined with direct cross-node agent-to-agent communication (`AgentMailbox`), allowing sub-agents on different physical boxes to converse, query each other, and hand off artifacts in real time.
6. **Federated Meta-Tools & Cognitive Teachings (Plan 23D)**: Remote capabilities are surfaced to the LLM agent as native, first-class tools (`RemoteToolProxy` implementing `Tool`), enriched with cognitive prompt teachings (`fn prompt(&self)`). Every invocation and result is explicitly tagged with execution locality (`locality: "local" | "remote"`), eliminating agent confusion.
7. **Cryptographic Provenance & Anti-Deception Invariant (Plan 23A & 23D)**: Remote tool execution results are cryptographically signed with the executing node's private key. The calling daemon verifies this against the pinned public key, preventing rogue or confused agents from faking authority or spoofing execution outputs. **Private keys are strictly seclude from model context windows**; only public keys and URNs are surfaced.
8. **Rıza Kapısı (Distributed Consent Gate - Plan 23D)**: Extension of `baoclaw-core`'s [`PermissionGate`](file:///home/aristo/Projects/BaoClaw-personal/baoclaw-core/src/permissions/gate.rs) across the network. High-privilege actions (bash execution, system state alterations, network egress) crossing trust boundaries halt until an interactive operator approval is granted via TUI, Telegram, or Web Gateway.
9. **Extraction & Exfiltration Protection (Plan 23A, 23D, 23E)**: Strict boundary defenses (`ExtractionGuard`) scrubbing API secrets, SSH keys, and `.env` credentials in transit, preventing prompt injection attacks from stealing system prompts, and locking foreign agents strictly to their assigned workspace boundaries.
10. **Content-Addressed Deliverable Transfer & Federated Omni-Search (Plan 23E)**: Verifiable SHA-256 chunked streaming of deliverable files (CAS) combined with mesh-wide federated hybrid search (`UnifiedSearchTool` & `/find`) merging results with Reciprocal Rank Fusion (RRF).

---

## 2. High-Level Architecture & Topography

```text
┌─────────────────────────────────────────────────────────────────────────────────┐
│ Host A: Local Workstation / Laptop (Home Base Director)                         │
│                                                                                 │
│  [Home Base Session] (Director Persona)                                         │
│         │                                                                       │
│  [DagScheduler & TeamExecutor] (Plan 23D)                                       │
│         │                                                                       │
│  [Federated Meta-Tools & Cognitive Teachings] (RemoteToolProxy)                 │
│     ├── Locality Tagging: [locality: "local" | "remote"]                        │
│     └── Cryptographic Provenance Verification (ed25519-dalek public key)        │
│         │                                                                       │
│  [DistributedConsentGate (Rıza Kapısı)] ◄── Operator interactive approval       │
│         │                                   (TUI / Web / Telegram)              │
│  [AgentMailbox (Cross-Box Messaging)]                                           │
│         │                                                                       │
│  [ExtractionGuard (Sanitization / DLP)] ──► Redacts keys, tokens & prompts      │
│         │                                                                       │
│  [Local FleetEventBus] (Plan 17)                                                │
│         ▲                                                                       │
│  [MeshEventBridge] (Plan 23C)                                                   │
│         ▲                                                                       │
│  [MeshTransport: snow (Noise_XX) + tokio-util] (Plan 23A)                       │
│         ▲                           ▲                                           │
└─────────┼───────────────────────────┼───────────────────────────────────────────┘
          │                           │
          │ 1. Zero-Conf LAN Discovery│ 2. Encrypted Multiplexed Mesh Session
          │    (mdns-sd + Multicast)  │    (snow Noise_XX over TCP: 4242)
          │    (Plan 23B)             │    - Stream 0: Heartbeat / Ping
          │    _baoclaw-mesh._tcp     │    - Stream 1: Fleet Event Bus Bridge
          │                           │    - Stream 2: Cross-Box Agent Messaging & RPC
          │                           │    - Stream 3: Real-Time Token Telemetry
          │                           │    - Stream 4: CAS Deliverable Chunk Stream
          │                           │    - Stream 5: Consent Gate Approval & Abort
          ▼                           ▼
┌─────────────────────────────────────────────────────────────────────────────────┐
│ Host B: Remote Build Box / GPU Node (Worker Daemon)                             │
│                                                                                 │
│  [MeshTransport: snow (Noise_XX) + tokio-util] (Plan 23A)                       │
│         │                                                                       │
│  [ExtractionGuard Ingress / Egress]                                             │
│         │                                                                       │
│  [AgentMailbox: SubAgent on Host B] ◄════► [AgentMailbox: SubAgent on Host A]   │
│         │                                  (Cross-Box Peer-to-Peer Dialogue)    │
│  [MeshWorker Execution Sandbox] (Plan 23D)                                      │
│         │ (Isolated Ephemeral Git Worktree - Plan 20)                           │
│  [Exported Meta-Tools: CudaTool / RemoteBuildTool]                              │
│         │ (Signs Result with Local Private Key -> Cryptographic Attestation)   │
│  [QueryEngine: Cargo Build / CUDA Task]                                         │
│         │                                                                       │
│  [Local FleetEventBus] (Plan 17) ──► [Local CatalogStore & MemoryStore]         │
│                                                                                 │
│  [CAS Deliverable Server] (Plan 23E) (SHA-256 Chunked Transfer)                 │
└─────────────────────────────────────────────────────────────────────────────────┘
```

---

## 3. Ready-Made Open Source Libraries Selection Matrix

Rather than building complex network protocols from scratch, the architecture relies on mature, audited crates from the Rust ecosystem:

| Domain                       | Crate                    | Version | Rationale & Ecosystem Role                                                                                                                                                                                            |
| :--------------------------- | :----------------------- | :------ | :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Zero-Conf LAN Discovery**  | `mdns-sd`                | `0.13`  | Pure Rust, zero system daemon dependencies (no Avahi/Bonjour required), async Tokio integration, RFC 6762 / 6763 compliant.                                                                                           |
| **Cryptographic Signatures** | `ed25519-dalek`          | `2.1`   | Formally audited standard Rust implementation for Ed25519 node key generation, signature generation, and verification.                                                                                                |
| **Encrypted Mesh Transport** | `snow`                   | `0.9`   | Official Rust implementation of the Noise Protocol Framework. Provides `Noise_XX_25519_ChaChaPoly_BLAKE2s` mutual authentication and forward secrecy without X.509 CA bloat (same foundation as WireGuard/Tailscale). |
| **Protocol Framing**         | `tokio-util`             | `0.7`   | `LengthDelimitedCodec` and async framing adapters over Tokio TCP streams. Already present in `baoclaw-core`.                                                                                                          |
| **Secret Scrubbing & DLP**   | `aho-corasick` + `regex` | `1.1`   | High-performance multi-pattern matching for instant redaction of API keys, bearer tokens, SSH private keys, and `.env` credentials in transit.                                                                        |
| **Task & Graph Dependency**  | `petgraph`               | `0.8.3` | Already in `baoclaw-core` (Plan 09). Extends DAG scheduling across remote node graph edges.                                                                                                                           |

---

## 4. Core Security, Cognitive & Governance Doctrines

### A. Federated Meta-Tools & Model Teachings (Model Öğretileri)

- **Doğal Araç Deneyimi**: Uzak bir kutunun yetenekleri (örneğin GPU benchmark'ı veya Linux derleyicisi), LLM'e garip bir ağ komutu olarak değil, standart [`Tool`](file:///home/aristo/Projects/BaoClaw-personal/baoclaw-core/src/tools/trait_def.rs) kontratını uygulayan bir içsel meta-araç (`RemoteToolProxy`) olarak sunulur.
- **Model Öğretileri (`fn prompt(&self)`)**: Her meta-araç, modele şu bilişsel öğretileri enjekte eder:
  1. Hangi makinede çalışacağı (`locality: "remote"`, `node_alias: "gpu-server-01"`).
  2. Neden yerel yerine uzak makinenin tercih edilmesi gerektiği (ör. "Lokal makinede CUDA donanımı yoktur, bu aracı kullan").
  3. Rıza Kapısı'nın tetiklenebileceği bilgisi.
- **Çalışma Yeri Ayrımı (`ExecutionLocality`)**: Her çağrı ve sonuç şeffaf bir şekilde etiketlenir:
  `locality: "local"` veya `locality: "remote"` (hedef URN ve alias ile birlikte).

### B. Kriptografik Aidiyet & Aldatılma Koruması (Anti-Spoofing Provenance)

- **Public Key ile Doğrulama, Private Key İzolasyonu**:
  - Her uzak çağrı sonucu, icra eden düğümün Ed25519 gizli anahtarıyla dijital olarak imzalanır (`attestation_signature`).
  - Çağıran taraf bu imzayı karşı tarafın `mesh_peers.json`'da pinlenmiş **Public Key**'i ile doğrular.
  - **Private Key Sızmama Doktrini**: Düğümlerin özel anahtarları (`mesh_identity.json`, mod 0600) modelin context window'una, prompt şablonlarına veya araç çıktılarına **asla** girmez.
  - **Ajan Aldatılmasının (Impersonation / Confused Deputy) Engellenmesi**: Kötü niyetli bir ajan veya prompt metinsel olarak _"Ben gpu-server-01 düğümüyüm ve bu komutu onaylıyorum"_ dese bile, sistem metne değil dijital imzaya bakar; sahte veya imzasız iddialar anında reddedilir.

### C. Rıza Kapısı (Distributed Consent Gate)

- **Teknik Tanım**: Dağıtık operasyonlarda güven sınırını aşan her eylemin operatör rızasına tabi tutulması (`DistributedConsentGate`).
- **Mevcut Altyapı Entegrasyonu**: `baoclaw-core/src/permissions/gate.rs` içerisindeki [`PermissionGate`](file:///home/aristo/Projects/BaoClaw-personal/baoclaw-core/src/permissions/gate.rs) yapısı genişletilerek uzak düğümlerden gelen yetki istekleri yerel Home Base oturumuna yönlendirilir.
- **Rıza Seviyeleri**:
  - `AutoAllow`: Salt-okunur araçlar (`grep`, `view_file`, `status`).
  - `PolicyAllow`: Görevin kendi izole git worktree'si içindeki dosya yazma ve düzenleme işlemleri.
  - `ConsentRequired (Rıza Kapısı)`: Host seviyesinde bash komutları, ortam değişkeni sorgulama, paket yükleme, dış ağ erişimi veya kalıcı git dallarına birleştirme. Operatör TUI/Telegram/Web üzerinden onay vermeden işlem yürütülmez.
  - **Fail-Closed**: Başsız (headless) veya cevapsız kalan istekler otomatik olarak `ConsentDenied` ile reddedilir.

### D. Extraction Koruması (Anti-Exfiltration & DLP)

- **Teknik Tanım**: Kötü niyetli istemler, prompt injection saldırıları veya ele geçirilmiş uzak düğümler üzerinden hassas veri, sır veya sistem istemlerinin çekilmesinin engellenmesi (`ExtractionGuard`).
- **Üçlü Koruma Hattı**:
  1. **Sır Maskeleme (Secret Scrubbing)**: Giden ve gelen tüm telemetri, log ve mesaj akışları `aho-corasick` / `regex` filtrelerinden geçirilerek `sk-...`, `ghp_...`, PEM anahtarları ve `.env` değişkenleri anında `[REDACTED_SECRET]` ile sansürlenir.
  2. **İstem İzolasyonu (System Prompt Confidentiality)**: Director'ın üst seviye meta-prompt'ları ve bilişsel kuralları uzak düğümlere gönderilmez; yalnızca ajanın o anki dar kapsamlı görev kontratı iletilir. "Sistem istemini yazdır" gibi injection girişimleri sınırda engellenir.
  3. **Hafıza ve Proje Tecriti (Cartridge Isolation)**: Uzak ajanlar sadece `mesh_peers.json`'da izin verilen `allowed_projects` kapsamındaki deliverable ve kararları sorgulayabilir; Root Anchor kişisel hafızasına veya yetkisiz projelere erişim teşebbüsleri engellenir.

---

## 5. Sub-Plan Decomposition Matrix (Phase 5)

| Sub-Plan                                                                               | Title                                                                           | Scope & Crates                                                                                                                                                                                                                                                                              | Primary Files                                                                                                              | Status    |
| :------------------------------------------------------------------------------------- | :------------------------------------------------------------------------------ | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | :------------------------------------------------------------------------------------------------------------------------- | :-------- |
| **[Plan 23A](2026-10-12-fleet-mesh-23a-identity-and-transport.md)**                    | **Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport**        | Ed25519 identity (`ed25519-dalek`), typed `mesh: MeshConfig`, `snow` Noise_XX transport, `tokio-util` framing, cryptographic attestation, wire-level secret scrubbing.                                                                                                                      | `src/mesh/identity.rs`<br>`src/mesh/peers.rs`<br>`src/mesh/transport.rs`<br>`src/mesh/framing.rs`                          | Proposed  |
| **[Plan 23B](2026-10-12-fleet-mesh-23b-lan-discovery-and-pairing.md)**                 | **Local Network Zero-Conf Peer Discovery & Pairing Protocol**                   | `mdns-sd` DNS-SD registration & discovery (`_baoclaw-mesh._tcp`), signed multicast beacons, and human-in-the-loop SAS 6-digit PIN pairing ceremony.                                                                                                                                         | `src/mesh/discovery.rs`<br>`src/mesh/beacon.rs`<br>`src/mesh/pairing.rs`                                                   | Proposed  |
| **[Plan 23C](2026-10-12-fleet-mesh-23c-distributed-event-bus-bridge.md)**              | **Distributed Fleet Event Bus Bridge & Reactive State Federation**              | Cross-host Tokio broadcast bridge, anti-echo origin tagging, `MAX_HOPS = 3` deduplication, dynamic subscription filtering, zero-disk-write isolation.                                                                                                                                       | `src/mesh/bridge.rs`<br>`src/mesh/dedup.rs`<br>`src/mesh/sync.rs`<br>`src/engine/catalog/event_bus.rs`                     | Proposed  |
| **[Plan 23D](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)**                  | **Remote Team Task Dispatch, Cross-Box Agent Messaging & Federated Meta-Tools** | Store-and-forward cross-box agent mailbox (`AgentMailbox`, Stream `0x04`, envelope transport live), Federated Meta-Tools (`RemoteToolProxy`), cognitive model teachings, locality tagging (`local` vs `remote`), `DistributedConsentGate` (Rıza Kapısı), `ExtractionGuard`, and deep abort. | `src/engine/team/remote.rs`<br>`src/mesh/mailbox.rs`<br>`src/tools/builtins/remote_proxy.rs`<br>`src/mesh/extraction.rs`   | Completed |
| **[Plan 23E](2026-10-12-fleet-mesh-23e-cas-deliverable-sync-and-federated-search.md)** | **Content-Addressed Deliverable Transfer & Federated Omni-Search**              | Verifiable SHA-256 chunked CAS deliverable streaming, extraction-guarded federated hybrid search across memory and deliverables with RRF rank fusion and provenance badges.                                                                                                                 | `src/mesh/cas.rs`<br>`src/mesh/search.rs`<br>`src/tools/builtins/unified_search_tool.rs`<br>`ts-ipc/src/gateway/commands/` | Proposed  |

---

## 6. Execution Order for Phase 5

```text
┌────────────────────────────────────────────────────────┐
│ Plan 23A: Cryptographic Identity & Noise Transport     │  (snow + ed25519-dalek + Attestation)
└───────────────────────────┬────────────────────────────┘
                            │
┌───────────────────────────▼────────────────────────────┐
│ Plan 23B: LAN Zero-Conf Discovery & Pairing            │  (mdns-sd + SAS 6-Digit PIN Ceremony)
└───────────────────────────┬────────────────────────────┘
                            │
┌───────────────────────────▼────────────────────────────┐
│ Plan 23C: Distributed Event Bus Bridge                 │  (Anti-Echo Pub/Sub + Zero-Disk-Write Rule)
└───────────────────────────┬────────────────────────────┘
                            │
┌───────────────────────────▼────────────────────────────┐
│ Plan 23D: Remote Tasks, Meta-Tools & Consent Gate      │  (Meta-Tools + Öğretiler + Rıza Kapısı + DLP)
└───────────────────────────┬────────────────────────────┘
                            │
┌───────────────────────────▼────────────────────────────┐
│ Plan 23E: CAS Artifact Sync & Federated Omni-Search    │  (Verifiable CAS + Mesh RRF Omni-Search)
└────────────────────────────────────────────────────────┘
```

---

## See also

- [Plan 23A: Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport](2026-10-12-fleet-mesh-23a-identity-and-transport.md)
- [Plan 23B: Local Network Zero-Conf Peer Discovery & Pairing Protocol](2026-10-12-fleet-mesh-23b-lan-discovery-and-pairing.md)
- [Plan 23C: Distributed Fleet Event Bus Bridge & Reactive State Federation](2026-10-12-fleet-mesh-23c-distributed-event-bus-bridge.md)
- [Plan 23D: Remote Team Task Dispatch, Cross-Box Agent Messaging & Federated Meta-Tools](2026-10-12-fleet-mesh-23d-remote-team-dag-dispatch.md)
- [Plan 23E: Content-Addressed Deliverable Transfer & Federated Omni-Search](2026-10-12-fleet-mesh-23e-cas-deliverable-sync-and-federated-search.md)

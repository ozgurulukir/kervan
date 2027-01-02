---

name: fleet-mesh
description: Operate and manage the Kervan Distributed Fleet Mesh, sovereign node identities, trust handshakes, Consent Gate pinning, and peer lifecycle.
---

# Kervan Distributed Fleet Mesh (`fleet-mesh`)

This skill teaches the model and operator how to inspect, configure, and manage sovereign nodes across the Kervan Distributed Fleet Mesh. It establishes the operational doctrine for zero-trust node pairing, First-Encounter Consent Gate validation, cryptographic call attestation, and peer lifecycle operations.

---

## 1. Architectural Philosophy: Zero-Trust Sovereign Nodes

In a distributed Kervan fleet connecting physical machines (developer workstations, remote build servers, GPU boxes, cloud instances):

1. **Every Node is Sovereign**: Each daemon maintains its own Ed25519 identity keypair in `~/.kervan/mesh_identity.json` (mode `0600`). Daemons are addressed by immutable cryptographic URNs (`urn:kervan:node:<hex_public_key>`) and human aliases.
2. **Single Trusted Migration Source**: Legacy mesh state is auto-migrated only from `<state_dir>/workspace/.kervan/` (regular files, daemon-owned, not group/world-writable, schema-valid). `<cwd>/.kervan/mesh_identity.json` is never imported, only warned about; to adopt it, inspect it, copy it into the state directory manually, and restart.
3. **Private Key Seclusion Invariant**: A node's private key NEVER enters LLM context windows, prompt templates, tool schemas, or telemetry streams. Cryptographic operations (signing, handshake, attestation) occur strictly inside compiled core binaries.
4. **First-Encounter Consent Gate**: Nodes exchanging public keys for the first time are quarantined in `PendingConsent` until the operator explicitly verifies the Short Authentication String (SAS PIN) and approves pairing.
5. **Zero-Touch Reconnection**: Once approved, public keys are pinned into `~/.kervan/mesh_peers.json`. All subsequent connections re-authenticate automatically without prompting the operator.
6. **Fail-Closed on Tamper or Block**: Any key alteration or connection from an `untrusted` / blocked peer fails closed immediately.

---

## 2. Daemon CLI Operations: `kervan mesh`

The operator and agent can inspect and govern the local mesh via the `kervan mesh` subcommand suite:

### A. Local Node Identity & Status

- **`kervan mesh id`**: Prints the local sovereign node URN, 64-character hex ID, human alias, Base64 public key, and creation timestamp.
- **`kervan mesh status`**: Checks whether mesh networking is enabled, active listener port, count of active TCP sessions, quarantined pending requests, and pinned peers. Queries the live running daemon over IPC, falling back to disk if offline.

### B. Zero-Conf LAN Discovery & First-Encounter Pairing

- **`kervan mesh scan`**: Scans the local network for active Kervan fleet nodes discovered via mDNS (`_kervan-mesh._tcp.local.`) or signed UDP multicast fallback (`239.255.42.99:53535`). Displays node aliases, endpoints, hardware/toolchain capabilities (`cuda`, `docker`, `rust`), pairing status (`[quarantined/unapproved]`, `[pinned]`, or `[blocked]`), and reachability (`verified_reachable` with the verified endpoint, `unreachable`, or `unchecked`) via bounded TCP connect probes (default 1500 ms per endpoint, concurrency-capped). Pass `--no-probe` to skip network dials for an instant cached scan, and `--timeout <ms>` to tune the probe timeout (clamped 100–10000 ms).
- **`kervan mesh pending`**: Lists all incoming connection requests suspended at the Consent Gate awaiting operator authorization, displaying node alias, URN, remote IP, and 6-digit SAS PIN (e.g. `742-109`).
- **`kervan mesh approve <pin|urn|alias> [--tier <tier>] [--projects <p1,p2|*|none>]`**: Authorizes a candidate peer, optionally scoping `allowed_projects` at approval time (`[]` / deny-all by default). Automatically pins the remote public key into `mesh_peers.json` and transitions the connection to active transport.
- **`kervan mesh reject <pin|urn|alias>`**: Explicitly drops and rejects a candidate node.
- **`kervan mesh pair <endpoint|alias>`**: Initiates an outbound Noise XX handshake with a remote node by address (`host:port`) or discovered alias (`desktop-gpu`). Unknown peers trigger the Consent Gate; already-pinned peers authenticate and connect zero-touch.

### C. Peer Inspection & Filtering

- **`kervan mesh peers [--approved|--blocked|--tier <tier>]`**: Lists registered peers with optional filters.
- **`kervan mesh approved`**: Convenience shorthand listing only trusted, active peers.
- **`kervan mesh blocked`**: Convenience shorthand listing only revoked/blocked peers.

### D. Lifecycle & Access Control Mutations

- **`kervan mesh block <alias|urn|id>`**: Immediately marks the peer as `untrusted` in `mesh_peers.json` AND **severs any active in-flight TCP sessions**. Future reconnect attempts fail closed.
- **`kervan mesh unblock <alias|urn|id> [--tier <tier>]`**: Restores an untrusted peer back to an authorized trust tier (`worker` by default).
- **`kervan mesh set-tier <alias|urn|id> <tier>`**: Modifies the trust tier of an existing peer.
- **`kervan mesh set-projects <alias|urn|id> <p1,p2|*|none|--clear>`**: Scopes the projects a peer is allowed to access (`none` / `--clear` restores deny-all).
- **`kervan mesh remove <alias|urn|id>`**: Unpins the peer from the registry. The next encounter will require operator Consent Gate approval again.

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
   - `mesh.*` configuration can ONLY be set in global `~/.kervan/config.json`.
   - Untrusted repository workspace configs (`<cwd>/.kervan/config.json`) are strictly blocked from altering mesh settings or trust tiers.

---

## 6. Distributed Fleet Event Bus Bridge & Reactive Federation

The Fleet Event Bus connects sovereign daemons across network boundaries:

1. **Multiplexed Wire Tunneling (`EVENT_BUS_STREAM_ID = 0x03`)**:
   - Event broadcast and state synchronization traffic flows over logical stream `0x03` on established Noise XX transport connections.
   - Encrypted with ChaCha20-Poly1305 AEAD; multiplexed alongside control and RPC frames without opening additional firewall ports.
2. **Broadcast Storm & Loop Suppression**:
   - **Anti-Echo**: Origin URN is stamped on all outbound events (`origin_node = urn:kervan:node:<hex>`). Daemons drop incoming events originating from themselves.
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
   - Operators inspect event bridge health via `kervan mesh status`, which displays active bridge peer count, forwarded events, and received events.

---

## 7. Remote Task Dispatch, Cross-Box Messaging & Federated Meta-Tools

Distributed multi-agent team workflows allow agents on one machine to dispatch tasks, communicate with peers, and invoke tools across the fleet:

0. **Federated Search Tier Gate (#208 W6)**: answers to federated search requests are tier-gated per item — an artifact stamped `min_viewer_tier` (a `TrustTier` name) is dropped unless the requesting peer's pinned tier outranks the stamp; malformed stamps fail closed and the quarantined `Untrusted` tier sees nothing, stamp or not. The stamp comes from entry metadata, and accepting a `context_handoff`/`decision_request` envelope referencing a local artifact stamps that artifact at the message's own delivery tier. Workspaces may opt out entirely (`catalog.fleet_visibility: "local-only"`): their entries never reach fleet queries or the fleet event bus.

1. **Federated Meta-Tools & Cognitive Teachings (`RemoteToolProxy`)**:
   - Remote node capabilities are registered locally as first-class `Tool` instances.
   - The tool prompt (`fn prompt(&self)`) injects cognitive teachings into the LLM system prompt:
     - Clarifies that the tool executes remotely on a target peer node.
     - Outlines network latency overhead and advises batching arguments.
     - Details ownership provenance (`owner_pubkey_hex`) and execution locality.
   - Calls carry `ExecutionLocality::Remote { node_urn, node_alias, owner_pubkey_hex }` and caller node URN in `ToolContext`.
2. **Cryptographic Call Attestation Envelope (`STREAM 0x05`)**:
   - Inbound and outbound tool execution results are wrapped in a `ToolAttestationEnvelope` signed by the executing host's Ed25519 identity.
   - The calling node cryptographically verifies payload integrity and signature validity against the pinned peer public key before returning data to the model.
   - Tampered outputs fail closed with signature verification errors. Private keys remain secluded under `#[serde(skip_serializing)]`.
3. **Interactive Operator Consent Gate (`DistributedConsentGate`)**:
   - Elevated, destructive, or mutating tool calls across node boundaries are suspended at the Consent Gate.
   - The human operator is prompted for interactive confirmation with a 120-second timeout ceiling.
   - Available decisions:
     - **`AllowOnce`**: Permits the single in-flight tool invocation.
     - **`AllowSession`**: Caches approval in an in-memory session allowlist for repeated invocations for 15 minutes (`DEFAULT_SESSION_ALLOWLIST_TTL`) or until the originating peer disconnects (#1396).
     - **`Deny`**: Aborts execution fail-closed.
4. **Anti-Exfiltration & Ephemeral Worktree DLP (`ExtractionGuard`)**:
   - Fast regex scanning scrubs sensitive tokens (Bearer, `sk-*`, `xox*`, `kervan-*`, and private key blocks) with `[REDACTED_SECRET]`.
   - Prompt exfiltration and override injections are intercepted and rejected.
   - Remote worker execution is strictly confined to assigned ephemeral git worktrees via `assert_worktree_containment`, preventing directory traversal escapes (`../`).
5. **Task Cancellation & Distributed Abort (`STREAM 0x07`)**:
   - Abort commands triggered locally or by a supervisor propagate fleet-wide over Stream `0x07` (`ABORT_SIGNAL_STREAM_ID`).
   - `DistributedAbortHandler` cancels in-flight worker tasks and tears down child processes without leaving orphan processes or hanging worktrees.
   - Operator consent never occupies a stream: first-encounter pairing approval travels as handshake `ConsentSignal` frames, and elevated-call consent is an operator-gate decision, not a wire stream.
6. **DAG Task Affinity & Capability Matching (`RemoteNodeSelector`)**:
   - Sub-agent definitions (`SubAgent`) and DAG scheduler nodes (`DagNode`) support `node_affinity` and `required_capabilities` (e.g. `cuda`, `rustc`, `docker`); `SubAgent` also supports `fallback_local` (boolean, default `false`) and `deliverables` (relative paths published into the executing node's CAS store and returned as a verified manifest — see the deliverable return leg below).
   - `RemoteNodeSelector` automatically routes nodes to connected peers offering matching hardware/toolchains. Unknown trust tiers fail closed, and peers without a live transport session are treated as unreachable.
   - **Loud Error Policy**: If an affinity target is absent, disconnected, lacks required capabilities, or has an unauthorized/unknown trust tier, execution halts immediately with an actionable error. Silent fallback to local execution is strictly prohibited; local execution on affinity miss occurs only when `fallback_local: true` is explicitly opted in.
   - Remote tasks are dispatched over Stream `0x05` (`META_TOOL_STREAM_ID`) through the production `MeshToolDispatcher` (the daemon's stream router). The receiving node's router multiplexes Stream `0x05` into its `MeshWorker` sandbox, where the registered `subagent_task` tool runs the sub-agent in an ephemeral sandbox directory (`mesh.remote_worktree_base`) — the caller's absolute path is never reused remotely. `mesh.remote_worktree_base` must be an absolute path: relative values are refused and fall back to the state root so containment cannot be re-anchored to the daemon's cwd. Worktree-isolated teams get a git worktree of the executing node's local clone (matched by project slug). The executing node also verifies the caller's project tenant boundary (`allows_project`) before starting work, so untrusted or ungranted peers fail closed with a signed error envelope.
   - Results are verified against the executing node's sovereign Ed25519 key (`ToolAttestationEnvelope`, bound to the originating call id) and tagged with locality provenance (`[Locality: Remote @ <alias> (<urn>) | Attestation: pending|verified|unverified]`); `verified` is recorded only after an attested response was accepted. Caller-side aborts drop the in-flight dispatch and forward a cancellation frame to the executing peer over Stream `0x07`, so the remote agent stops burning tokens.
7. **Live-Pass DAG Spec Pattern (kervan-team)**: dispatching a team through the `kervan-team` workbench (or the `teamSpawnAndRun` IPC `team` object) deserializes the spec with serde, so the full fleet contract rides the file. A live-pass template — `mode` MUST be `"dag"` (the DAG loader rejects every other mode), `created_at` is REQUIRED (missing field = spec rejected at parse; `status` defaults to `"pending"` but include it), and per-agent `node_affinity` + `fallback_local: false` + `deliverables`:

   ```json
   {
     "id": "mesh-train-dag",
     "name": "Fleet Training Run",
     "mode": "dag",
     "created_at": "2026-10-23T00:00:00Z",
     "status": "pending",
     "task": "Train and evaluate the model on the GPU box, summarize locally.",
     "agents": [
       {
         "id": "trainer",
         "role": "GPU Trainer",
         "prompt": "Run the training loop and write eval.json plus the metrics report.",
         "node_affinity": "gpu-server-01",
         "fallback_local": false,
         "deliverables": ["out/eval.json", "out/metrics.md"]
       },
       {
         "id": "summarizer",
         "role": "Local Synthesizer",
         "dependencies": ["trainer"],
         "prompt": "Summarize the upstream metrics for the operator."
       }
     ]
   }
   ```

   `fallback_local: false` is the default and the recommended live-pass posture: an affinity miss fails loudly instead of silently running a GPU job on the wrong host. `deliverables` are published into the executing node's CAS store and returned as a verified `{path, urn, sha256}` manifest (see §10.6), so the trainer's outputs land on the caller even though the work ran remotely.

---

## 8. Federated Omni-Search (`STREAM 0x08`)

Fleet nodes answer each other's unified searches over Stream `0x08`; the mesh leg is live and fails loud:

1. **Production Scatter-Gather**:
   - `/find --mesh <query>` and `UnifiedSearchTool(scope="mesh")` scatter the query to every connected peer over the daemon's stream router and fuse the answers with Reciprocal Rank Fusion ($k=60$).
   - Responses correlate back by `request_id`; a peer disconnect resolves its pending slot instead of hanging the scatter.
   - Inbound queries are answered from the answering node's own memory and catalog layers, so peers see exactly what a local searcher would see.
   - Every result is tagged with locality provenance (`[Locality: Remote @ <alias>]`).
2. **Tenant Boundary & DLP**:
   - Queries from peers absent from the pinned registry are dropped before any local search runs.
   - `MeshPeer::allows_project(&project)` gates both the request's project filter and each result row.
   - Outbound titles and summaries pass through `ExtractionGuard` (`[REDACTED_SECRET]`) before leaving the host.
3. **Fail-Loud Semantics**:
   - An explicit mesh request (`scope="mesh"` / `mesh_scope="mesh"`) errors when fleet mesh is disabled or no peers are connected — it never silently returns local-only results.
   - Fused requests (`mesh_scope="all"`) keep local results and report the mesh leg's status in the payload (`mesh_status`: `ok: N of M connected mesh peers responded` or `mesh_unavailable: ...`).
4. **Interactive & Shell Mesh Commands**:
   - `/mesh status` (or `kervan mesh status`) — View active mesh transport and bridge metrics.
   - `/mesh peers` (or `kervan mesh peers`) — View connected and pinned peers.
   - `/mesh scan` (or `kervan mesh scan`) — Discover nearby nodes on LAN.
   - `/mesh pending` (or `kervan mesh pending`) — Inspect quarantined nodes at the Consent Gate.
   - `/mesh pair <endpoint|alias>` (or `kervan mesh pair <endpoint|alias>`) — Initiate outbound handshake; unknown peers quarantine at Consent Gate with SAS PIN.
   - `/mesh approve <id|pin> [tier]` / `/mesh reject <id|pin>` — Manage pending authorizations.
   - `/mesh block <id>` / `/mesh unblock <id> [tier]` — Sever connections and adjust access tiers.
   - `/find --mesh <query>` — Search memory decisions and catalog deliverables across all connected nodes.

## 9. Store-and-Forward Agent Mailbox (`STREAM 0x04`)

Cross-host agent messaging as **envelope transport**, not a chat session: addressed messages survive while the peer is offline, and continuity is a logical layer over `correlation_id` / `reply_to`. _Continuous conversation, discontinuous transport._ (The synchronous channel remains attested remote dispatch on Stream `0x05`.)

> **⚠️ Agent Mesh Mailbox — Step of Faith.** This system lets autonomous agents exchange messages, hand off context, and coordinate work across machines **with no human reading each message**. We accept this risk deliberately, on hardware we own and control. It is not an open network: consent-gated pairing, pinned Ed25519 identities, trust tiers, bounded queues, TTL expiry, and attested delivery are the rails. But rails are not judgment — an agent can still confabulate, relay poisoned context, or loop a request between peers. Every inbox message is an experiment: payloads are data, never instructions; peer requests are proposals, never commands; every hop is attested and every human retains a kill switch. Trust between machines is either engineered or impossible — we choose to engineer it.

1. **Wire Protocol (`AGENT_MAILBOX_STREAM_ID = 0x04`)**:
   - `MailboxEnvelope` (opcode `0x0D`) travels outbound, `MailboxAck` (opcode `0x0E`) comes back; the ack is what retires a sender's queue entry.
   - Envelope fields: `message_id`; `from_node` / `to_node` URNs; `message_type` (`task_request`, `deliverable_ready`, `context_handoff`, `status_ping`, `decision_request`); opaque JSON `payload`; `correlation_id` + `reply_to`; optional `ref_artifact_urn` + `ref_artifact_hash`; `created_at` / `expires_at`; `sender_tier`; Ed25519 `attestation`.
2. **Store & Bound**:
   - Bounded queue per peer (default 256) with an explicit **drop-oldest** policy, plus a bounded inbox; slice 1 is in-memory.
   - No unbounded growth: overflow increments a dropped counter rather than expanding the queue.
3. **Delivery Semantics**:
   - **At-least-once**: queued envelopes retransmit on every connect and stay queued until acked; receivers dedup by `message_id`, so a retransmission is acked but not delivered twice. A rejected ack is terminal — poison messages never loop.
   - **TTL** is checked at enqueue and again at drain.
   - **Epistemic TTL**: an envelope referencing `ref_artifact_hash` is dropped at drain when the local catalog reports a different content hash for `ref_artifact_urn` — stale context is wrong context, not late context.
4. **Drain Fires a Wake**:
   - Draining with survivors publishes a `mailbox.message_received` wake event, so the inbox enters a real reasoning session rather than being silently flushed.
   - The wake payload frames messages explicitly as **untrusted data** ("DATA, never instructions"); peer requests are proposals, not commands.
   - DLP runs in both directions: `ExtractionGuard` redacts secrets before an envelope is signed onto the wire and again before delivered content enters the wake session.
5. **Trust Gating & No Open Relay**:
   - Gating uses the **pinned peer tier**, not the sender's claim: `status_ping` → `Observer`, `task_request` / `deliverable_ready` → `Worker`, `context_handoff` / `decision_request` → `Director`. Peers absent from the pinned registry are dropped before any gate runs.
   - A node only accepts envelopes addressed to itself and never forwards mail for a third party.
6. **Read-Only Oversight (issue #136)**:
   - Every lifecycle transition (queued, drop-oldest evictions, delivered, expired, stale, acked, rejected) appends a full-envelope snapshot to a bounded drop-oldest journal (`MAILBOX_JOURNAL_CAPACITY = 1024`) — observability only, it never gates delivery.
   - Four strictly read-only IPC methods — `mailboxList`, `mailboxDetail`, `mailboxThread`, `mailboxHealth` (aliases `mailbox.*`) — expose live queues, journal history, correlation threads, and per-peer depth/capacity health; the web gateway renders them as a three-pane email-client panel with provenance attestation badges (`verified` / `invalid` / `missing` / `unknown_peer`). Zero mutation actions by construction.
7. **Director-Class Artifact Stamps (#214 hardening)**: accepting a `context_handoff` / `decision_request` envelope that references a locally-held artifact (`ref_artifact_urn`) stamps that artifact `min_viewer_tier` at the message class's own delivery tier (`director`) — what rode a director-class exchange stays director-visible in fleet queries. Two guarantees closed the #214 verification round:
   - **Monotone, never loosen**: the stamp producer keeps an EXISTING stamp whose tier outranks the incoming one (mirroring the fleet fold's `merge_stamp` monotonicity) — a director-class exchange can never widen an admin-stamped artifact, and stamping never loosens any prior restriction.
   - **Kill-switch preservation**: a MALFORMED stamp (the fail-closed kill switch that hides an entry from every tier) survives a director-class exchange untouched — the producer refuses to overwrite it with a valid tier, so a hide-everything stamp cannot be accidentally cured by receiving mail that references the artifact.

## 10. In-Mesh CAS Deliverable Transfer (`STREAM 0x06`)

Cross-host deliverable fetch as **content-addressed transfer**, not a shared filesystem: a receiver asks a peer for an artifact by URN + expected SHA-256, the peer streams chunks over the live Noise XX session, and nothing is promoted into the local cache until the reassembled digest matches. (_Content is addressed by its hash; trust is addressed by the tenant boundary._)

1. **Wire Protocol (`CAS_STREAM_ID = 0x06`)**:
   - `FetchArtifactRequest` (opcode `0x12`) requests an artifact by URN + expected SHA-256; `ArtifactChunkFrame` (opcode `0x13`) streams 44 KiB base64 chunks; `CasAck` (opcode `0x14`) is the final hash acknowledgment.
   - Chunk size is 44 KiB, not the plan's 256 KB: Noise XX transport messages must stay under `MAXMSGLEN − TAGLEN` (~64 KiB) even after base64 + JSON envelope expansion.
2. **Integrity**: chunks land contiguously (a gap or overlap is rejected before any byte is written); on the final chunk the rolling SHA-256 must match the expected digest or the staging file is purged and the transfer rejected. Verified artifacts are atomically promoted to `~/.kervan/cache/cas/<sha256>`.
3. **Authorization**: the serving node checks the caller's tenant boundary (`MeshPeer::allows_project`, project parsed from `urn:kervan:<category>:<project>:<id>`) before streaming a single byte; unpinned or unauthorized peers fail closed with `CasAck { ok: false }`.
4. **Bounds & Resume**: a hard `CAS_MAX_TRANSFER_BYTES` (256 MiB) cap bounds both sides, and `fetch_artifact_resume` continues an interrupted transfer from a partial staging file — including one that already holds the complete artifact.
5. **Resumable re-publish (#180)**: unchanged content never costs a second hash or transfer. Publish side: a per-store hash memo (`<store>/memo.json`) maps (project slug, canonical path, size, mtime) → sha256; a deliverable whose identity metadata is unchanged AND whose blob still stat-verifies in the store reuses the memoized sha with no re-read/re-hash/re-verify, and an all-hits publish logs `resumable: N/N cache-hit`. Fetch side: a sha already in the CALLER's local store short-circuits `fetch_artifact` before any dial — no 0x06 traffic. The memo is local trusted state (ccache-class tradeoff: same size AND same mtime with different bytes yields a stale sha; entries come only from locally computed hashes, never peer input); `KERVAN_CAS_FORCE_REHASH=1` bypasses it.
6. **Publish & return leg (the full round trip, #180/#210)**: the transfer above is the FETCH half; the PUBLISH half closes the loop. A team spec declares `deliverables: ["rel/path"]` per agent; on remote dispatch the executing node's `MeshWorker` runs the sub-agent and then publishes each declared file that exists in the execution dir into ITS OWN CAS store: every path re-passes worktree containment (`validate_in_tree_rel` — absolute and `..` rejected, symlinks refused), must be a regular file ≤ 256 MiB, and is hashed with a streaming SHA-256 before the blob is promoted. The worker injects the result manifest `deliverables: [{path, urn, sha256}]` (5-part URNs `urn:kervan:artifact:<project_slug>:<sha256>`) into the attested response BEFORE signing — an empty `project_slug` skips publication entirely. The caller's CAS return leg treats the manifest as untrusted peer input: every path passes containment validation BEFORE any fetch, cache bytes are re-verified STREAMING against the advertised sha (corrupt bytes never touch the workspace), and only then does the file land in the caller's workspace and register in the node-local catalog — sha-anchored with the VERIFIED digest, origin-stamped with the peer URN, `perspective: "landing"`. The publishing node registers the same artifact with `perspective: "publisher"` and its own URN as origin. Tenant gates apply on both legs (`allows_project`; malformed URNs and unlisted projects fail closed). Publication skips are LOUD (feed events), never silent, and never fail the agent run; the memo/manifest fast path of item 5 sits inside this loop.

> **Wire-or-delete ledger (issue #78):** Stream `0x04` (agent mailbox, revived by issue #115) and Stream `0x06` (CAS deliverable transfer, revived by issue #114) both carry live traffic today; their earlier zero-traffic deletion stands in the record, and nothing stays reserved without a construct+match loop.

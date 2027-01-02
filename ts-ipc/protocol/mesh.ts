/** Distributed Fleet Mesh IPC payloads and method map (Plan 23A-23E, #914, #918). */

export type BeaconRejectionReason = "skew" | "parse" | "format" | "signature";

export interface BeaconRejectionSummary {
  alias: string;
  fingerprint: string;
  reason: BeaconRejectionReason;
  detail: string;
  count: number;
  last_seen_at: number;
}

export interface MeshToolConsentRequest {
  request_id: string;
  originating_node_id: string;
  executing_node_id: string;
  agent_name: string;
  tool_name: string;
  command_summary: string;
  /** Externally tagged: "Local" or { Remote: { node_urn, node_alias, owner_pubkey_hex } }. */
  locality?: string | { Remote: Record<string, string> };
  risk_tier: "low" | "medium" | "high" | "critical";
  requested_at: number;
}

export interface MeshStatusResult {
  /** Mirrors `server_running`: a transport server is actually bound. */
  enabled: boolean;
  node_id: string;
  node_urn: string;
  alias: string;
  /** Absent (unbound) when no transport listener is running (#1299). */
  bind_addr?: string;
  /** Absent (unbound) when no transport listener is running (#1299). */
  listen_port?: number;
  /** Whether the mesh transport server is actually running (#1299). */
  server_running?: boolean;
  /** Whether a discovery service is actually running (#1299). */
  discovery_running?: boolean;
  active_peer_count: number;
  pending_consent_count: number;
  pinned_peer_count: number;
  discovery_enabled?: boolean;
  discovered_peer_count?: number;
  bridge_active_peer_count?: number;
  bridge_forwarded_event_count?: number;
  bridge_received_event_count?: number;
  /** Elevated inbound tool executions awaiting operator consent (#636). */
  pending_tool_consents?: MeshToolConsentRequest[];
  /** Bounded per-alias beacon rejection counters (#914). */
  beacon_rejections?: BeaconRejectionSummary[];
}

export interface MeshPeer {
  node_id: string;
  node_urn: string;
  alias: string;
  trust_tier: string;
  endpoints: string[];
  allowed_projects?: string[];
  last_seen_at?: number;
}

export type MeshPeersResult = { peers: MeshPeer[] } | MeshPeer[];

export interface MeshDiscoveredPeer {
  alias: string;
  node_id: string;
  node_urn: string;
  endpoints?: string[];
  endpoint?: string;
  capabilities?: string[];
  reachability?: string;
}

export type MeshScanResult =
  | {
      discovered: MeshDiscoveredPeer[];
      rejections?: BeaconRejectionSummary[];
      /** "disabled" when mesh.enabled=false, "unavailable" when mesh is
       *  on but no discovery service is running, else "available" (#1299). */
      discovery_state?: "available" | "disabled" | "unavailable";
      mesh_enabled?: boolean;
    }
  | MeshDiscoveredPeer[];

export interface MeshPendingCandidate {
  candidate_peer: {
    alias: string;
    node_urn: string;
    node_id: string;
  };
  sas_code: string;
  remote_addr: string;
  created_at?: number;
}

export type MeshPendingResult =
  { pending: MeshPendingCandidate[] } | MeshPendingCandidate[];

export interface MeshPairResult {
  status: string;
  peer?: {
    alias: string;
    node_urn: string;
    node_id: string;
    trust_tier: string;
  };
  candidate_peer?: {
    alias: string;
    node_urn: string;
    node_id: string;
  };
  sas_code?: string;
}

/** Wire shape of `meshApproveConsent`: tool-consent or peer approval. */
export interface MeshApproveConsentResult {
  status: string;
  tool_consent?: MeshToolConsentRequest;
  peer?: MeshPeer;
}

/** Wire shape of `meshRejectConsent`: tool-consent or pending-peer rejection. */
export interface MeshRejectConsentResult {
  status: string;
  tool_consent?: MeshToolConsentRequest;
  node_id?: string;
  dropped?: boolean;
}

/**
 * Wire shape shared by meshBlock/meshUnblock/meshRemovePeer/meshSetTier/
 * meshSetProjects: `{status, peer}` (`peer` is null on the remove
 * registry-fallback path).
 */
export interface MeshPeerActionResult {
  status: string;
  peer?: MeshPeer | null;
}

export interface MeshMethodMap {
  meshStatus: {
    params: Record<string, unknown> | void;
    result: MeshStatusResult;
  };
  meshPeers: {
    params: { filter?: string; tier?: string } | void;
    result: MeshPeersResult;
  };
  meshPending: {
    params: void | Record<string, unknown>;
    result: MeshPendingResult;
  };
  meshScan: {
    params:
      | void
      | { probe?: boolean; timeout_ms?: number }
      | Record<string, unknown>;
    result: MeshScanResult;
  };
  meshPair: { params: { endpoint: string }; result: MeshPairResult };
  meshApproveConsent: {
    params: { node_id: string; tier?: string; projects?: string[] };
    result: MeshApproveConsentResult;
  };
  meshRejectConsent: {
    params: { node_id: string };
    result: MeshRejectConsentResult;
  };
  meshBlock: {
    params: { identifier: string };
    result: MeshPeerActionResult;
  };
  meshUnblock: {
    params: { identifier: string; tier?: string };
    result: MeshPeerActionResult;
  };
  meshRemovePeer: {
    params: { identifier: string };
    result: MeshPeerActionResult;
  };
  meshSetTier: {
    params: { identifier: string; tier: string };
    result: MeshPeerActionResult;
  };
  meshSetProjects: {
    params: { identifier: string; projects: string[] };
    result: MeshPeerActionResult;
  };
}

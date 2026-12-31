import type {
  BeaconRejectionSummary,
  MeshDiscoveredPeer,
  MeshPeer,
  MeshPeersResult,
  MeshPendingCandidate,
  MeshPendingResult,
  MeshScanResult,
  MeshStatusResult,
} from "../protocol/payloads.js";
import {
  sanitizeAlias,
  sanitizeDetail,
  sanitizeTerminalText,
} from "../sanitize.js";

/** Display-only strip for peer-advertised free text (endpoints, projects):
 *  the mDNS no-address fallback stores the peer-announced hostname raw
 *  (discovery.rs), so an endpoint can carry terminal escapes despite the
 *  beacon signature. Matching/routing keeps the raw value. */
function sanitizeDisplayText(value: string): string {
  return sanitizeDetail(sanitizeTerminalText(value));
}

export function normalizeMeshPeers(res: MeshPeersResult): MeshPeer[] {
  return Array.isArray(res) ? res : (res?.peers ?? []);
}

export function normalizeMeshDiscovered(
  res: MeshScanResult,
): MeshDiscoveredPeer[] {
  return Array.isArray(res) ? res : (res?.discovered ?? []);
}

export function normalizeMeshPending(
  res: MeshPendingResult,
): MeshPendingCandidate[] {
  return Array.isArray(res) ? res : (res?.pending ?? []);
}

export function resolveDiscoveredEndpoint(
  peer: MeshDiscoveredPeer,
): string | undefined {
  return peer.endpoints?.[0] || peer.endpoint;
}

export function formatDiscoveredEndpoints(peer: MeshDiscoveredPeer): string {
  const joined = peer.endpoints?.map(sanitizeDisplayText).join(", ");
  if (joined) return joined;
  return peer.endpoint ? sanitizeDisplayText(peer.endpoint) : "unknown";
}

export function findDiscoveredPeer(
  discovered: MeshDiscoveredPeer[],
  target: string,
): MeshDiscoveredPeer | undefined {
  const lower = target.toLowerCase();
  return discovered.find(
    (p) =>
      p.alias?.toLowerCase() === lower ||
      p.node_id === target ||
      p.node_urn === target,
  );
}

export function normalizeMeshRejections(
  res: MeshScanResult,
): BeaconRejectionSummary[] {
  return Array.isArray(res) ? [] : (res?.rejections ?? []);
}

export function formatAllowedProjects(projects?: string[]): string {
  return projects && projects.length > 0
    ? projects.map(sanitizeDisplayText).join(", ")
    : "none (deny-all)";
}

export function formatMeshPeersMarkdown(
  peers: MeshPeer[],
  formatCode: (s: string) => string,
): string {
  if (peers.length === 0) {
    return "No mesh peers registered in mesh_peers.json.";
  }
  const lines = [`### Trusted Mesh Peers (${peers.length} peers)`];
  for (const peer of peers) {
    const projs = formatAllowedProjects(peer.allowed_projects);
    lines.push(
      `- **${sanitizeAlias(peer.alias)}** [${peer.trust_tier.toUpperCase()}] (${formatCode(peer.node_urn)})\n  *Endpoints*: ${peer.endpoints.map(sanitizeDisplayText).join(", ") || "none"} | *Projects*: ${projs}`,
    );
  }
  return lines.join("\n");
}

export function formatReachabilityLabel(
  peer: MeshDiscoveredPeer,
  tags: { reachable: string; unreachable: string; unchecked: string },
): string {
  if (peer.reachability === "verified_reachable") return tags.reachable;
  if (peer.reachability === "unreachable") return tags.unreachable;
  return tags.unchecked;
}

export function formatMeshScanMarkdown(
  discovered: MeshDiscoveredPeer[],
  formatCode: (s: string) => string,
  rejections: BeaconRejectionSummary[] = [],
  discoveryState?: "available" | "disabled" | "unavailable",
  meshEnabled?: boolean,
): string {
  const lines: string[] = [];
  if (discoveryState === "disabled") {
    if (meshEnabled === false) {
      lines.push(
        "Mesh is disabled (mesh.enabled=false in ~/.kervan/config.json) — discovery is not running.",
      );
    } else {
      lines.push(
        'Mesh discovery is disabled (discovery_enabled=false or discovery_mode="disabled").',
      );
    }
  } else if (discoveryState === "unavailable") {
    lines.push(
      "Mesh discovery is unavailable in this daemon — the discovery service is not running.",
    );
  } else if (discovered.length === 0) {
    lines.push("No active peers discovered on local subnet.");
  } else {
    lines.push(`### Discovered Mesh Candidates (${discovered.length} found)`);
    for (const p of discovered) {
      const ep = formatDiscoveredEndpoints(p);
      lines.push(
        `- **${sanitizeAlias(p.alias)}** @ \`${ep}\` (${formatCode(p.node_urn)})`,
      );
    }
  }
  if (rejections.length > 0) {
    lines.push(`\n### Rejected Discovery Beacons (${rejections.length})`);
    for (const r of rejections) {
      lines.push(
        `- **${sanitizeAlias(r.alias)}** (${formatCode(r.fingerprint)}) [${r.reason} x${r.count}]: ${sanitizeDetail(r.detail)}`,
      );
    }
  }
  return lines.join("\n");
}

export function formatMeshStatusMarkdown(
  res: MeshStatusResult,
  formatter: { bold(text: string): string; code(text: string): string },
): string {
  const serverRunning =
    res.server_running ?? (res.enabled && res.listen_port !== undefined);
  const lines = [
    `### Fleet Mesh Topology Status`,
    `- **Node Alias**: ${formatter.code(sanitizeAlias(res.alias))}`,
    `- **Node URN**: ${formatter.code(res.node_urn)}`,
  ];
  if (!serverRunning) {
    lines.push(
      "- **Listen Socket**: (unbound — mesh server not running)",
      "- **Mesh**: disabled",
    );
  } else {
    lines.push(
      `- **Listen Socket**: \`${res.bind_addr ?? "?"}:${res.listen_port ?? "?"}\``,
    );
  }
  lines.push(
    `- **Active Peers**: ${res.active_peer_count} connected`,
    `- **Pinned Peers**: ${res.pinned_peer_count}`,
  );
  if (res.pending_consent_count > 0) {
    lines.push(
      `- **Consent Gate**: ${res.pending_consent_count} pending approval`,
    );
  }
  const toolConsents = Array.isArray(res.pending_tool_consents)
    ? res.pending_tool_consents
    : [];
  if (toolConsents.length > 0) {
    lines.push(
      `- **Tool Consents**: ${toolConsents.length} awaiting operator decision`,
    );
    for (const req of toolConsents) {
      lines.push(
        `  - ${formatter.code(sanitizeDisplayText(req.tool_name))} from ${formatter.code(sanitizeDisplayText(req.originating_node_id))} [${req.risk_tier}] ${sanitizeDisplayText(req.command_summary)} — \`/mesh approve ${req.request_id}\` / \`/mesh reject ${req.request_id}\``,
      );
    }
  }
  if (res.discovery_enabled) {
    lines.push(
      `- **LAN Discovery**: ${res.discovered_peer_count ?? 0} discovered`,
    );
  }
  if (res.bridge_forwarded_event_count !== undefined) {
    lines.push(
      `- **Event Bus Bridge**: ${res.bridge_active_peer_count ?? 0} attached, ${res.bridge_forwarded_event_count} forwarded, ${res.bridge_received_event_count} received`,
    );
  }
  const rejections = Array.isArray(res.beacon_rejections)
    ? res.beacon_rejections
    : [];
  if (rejections.length > 0) {
    lines.push(
      `- **Beacon Rejections**: ${rejections.length} recent failure(s)`,
    );
    for (const r of rejections) {
      lines.push(
        `  - ${formatter.code(sanitizeAlias(r.alias))} (${formatter.code(r.fingerprint)}) [${r.reason} x${r.count}]: ${sanitizeDetail(r.detail)}`,
      );
    }
  }
  return lines.join("\n");
}

export function formatMeshPendingMarkdown(
  pending: MeshPendingCandidate[],
): string {
  if (pending.length === 0) {
    return "No pending peers waiting at the Consent Gate.";
  }
  const lines = [`### Pending Consent Gate Authorizations`];
  for (const item of pending) {
    lines.push(
      `- **${sanitizeAlias(item.candidate_peer.alias)}** (Addr: \`${item.remote_addr}\`)\n  *SAS PIN*: \`${item.sas_code}\` | *Node ID*: \`${item.candidate_peer.node_id}\`\n  Approve: \`/mesh approve ${item.candidate_peer.node_id} [worker|director|admin]\``,
    );
  }
  return lines.join("\n");
}

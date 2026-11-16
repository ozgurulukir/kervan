import type {
  MeshDiscoveredPeer,
  MeshPeer,
  MeshPeersResult,
  MeshPendingCandidate,
  MeshPendingResult,
  MeshScanResult,
} from "../protocol/payloads.js";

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
  return peer.endpoints?.join(", ") || peer.endpoint || "unknown";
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

export function formatMeshPeersMarkdown(
  peers: MeshPeer[],
  formatCode: (s: string) => string,
): string {
  if (peers.length === 0) {
    return "No mesh peers registered in mesh_peers.json.";
  }
  const lines = [`### Trusted Mesh Peers (${peers.length} peers)`];
  for (const peer of peers) {
    const projs = peer.allowed_projects?.join(", ") || "*";
    lines.push(
      `- **${peer.alias}** [${peer.trust_tier.toUpperCase()}] (${formatCode(peer.node_urn)})\n  *Endpoints*: ${peer.endpoints.join(", ") || "none"} | *Projects*: ${projs}`,
    );
  }
  return lines.join("\n");
}

export function formatMeshScanMarkdown(
  discovered: MeshDiscoveredPeer[],
  formatCode: (s: string) => string,
): string {
  if (discovered.length === 0) {
    return "No active peers discovered on local subnet.";
  }
  const lines = [`### Discovered Mesh Candidates (${discovered.length} found)`];
  for (const p of discovered) {
    const ep = formatDiscoveredEndpoints(p);
    lines.push(`- **${p.alias}** @ \`${ep}\` (${formatCode(p.node_urn)})`);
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
      `- **${item.candidate_peer.alias}** (Addr: \`${item.remote_addr}\`)\n  *SAS PIN*: \`${item.sas_code}\` | *Node ID*: \`${item.candidate_peer.node_id}\`\n  Approve: \`/mesh approve ${item.candidate_peer.node_id} [worker|director|admin]\``,
    );
  }
  return lines.join("\n");
}

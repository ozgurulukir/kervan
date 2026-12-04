import type { IpcClient } from "../../client.js";
import type {
  MeshDiscoveredPeer,
  MeshPairResult,
  MeshPeersResult,
  MeshPendingResult,
  MeshScanResult,
  MeshStatusResult,
} from "../../protocol/payloads.js";
import { MESH_USAGE, parseMeshTier } from "../../mesh/commandSpec.js";
import {
  findDiscoveredPeer,
  formatMeshPeersMarkdown,
  formatMeshPendingMarkdown,
  formatMeshScanMarkdown,
  normalizeMeshDiscovered,
  normalizeMeshPeers,
  normalizeMeshPending,
  resolveDiscoveredEndpoint,
} from "../../mesh/format.js";

export interface MeshBridgeFormatter {
  bold(text: string): string;
  code(text: string): string;
}

export type MeshRpcClient = Pick<IpcClient, "request">;

export async function handleGatewayMesh(
  args: string,
  client: MeshRpcClient,
  formatter: MeshBridgeFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const trimmed = args.trim();
  const [subcommand, ...rest] = trimmed ? trimmed.split(/\s+/) : ["status"];
  const sub = (subcommand || "status").toLowerCase();

  try {
    switch (sub) {
      case "status": {
        const res = await client.request<MeshStatusResult>("meshStatus", {});
        const lines = [
          `### Fleet Mesh Topology Status`,
          `- **Node Alias**: ${formatter.code(res.alias)}`,
          `- **Node URN**: ${formatter.code(res.node_urn)}`,
          `- **Listen Socket**: \`${res.bind_addr}:${res.listen_port}\``,
          `- **Active Peers**: ${res.active_peer_count} connected`,
          `- **Pinned Peers**: ${res.pinned_peer_count}`,
        ];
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
              `  - ${formatter.code(req.tool_name)} from ${formatter.code(req.originating_node_id)} [${req.risk_tier}] ${req.command_summary} — \`/mesh approve ${req.request_id}\` / \`/mesh reject ${req.request_id}\``,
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
        return lines.join("\n");
      }

      case "peers": {
        const res = await client.request<MeshPeersResult>("meshPeers", {});
        const tierFlag = rest.indexOf("--tier");
        const tierFilter =
          tierFlag >= 0 ? (rest[tierFlag + 1] || "").toLowerCase() : "";
        const approvedOnly = rest.includes("--approved");
        const blockedOnly = rest.includes("--blocked");
        const peers = normalizeMeshPeers(res).filter((peer) => {
          const tier = String(peer.trust_tier).toLowerCase();
          if (tierFilter && tier !== tierFilter) return false;
          if (approvedOnly && tier === "untrusted") return false;
          if (blockedOnly && tier !== "untrusted") return false;
          return true;
        });
        return formatMeshPeersMarkdown(peers, (s) => formatter.code(s));
      }

      case "scan": {
        const res = await client.request<MeshScanResult>("meshScan", {});
        return formatMeshScanMarkdown(normalizeMeshDiscovered(res), (s) =>
          formatter.code(s),
        );
      }

      case "pending": {
        const res = await client.request<MeshPendingResult>("meshPending", {});
        return formatMeshPendingMarkdown(normalizeMeshPending(res));
      }

      case "pair": {
        const target = rest[0];
        if (!target) {
          return `Usage: /mesh pair <endpoint|alias>`;
        }

        let endpoint = target;
        if (!target.includes(":")) {
          let discovered: MeshDiscoveredPeer[] = [];
          try {
            const scanRes = await client.request<MeshScanResult>("meshScan", {
              probe: false,
            });
            discovered = normalizeMeshDiscovered(scanRes);
          } catch {
            // scan failed or empty
          }
          const match = findDiscoveredPeer(discovered, target);
          const candidateEp = match
            ? resolveDiscoveredEndpoint(match)
            : undefined;
          if (candidateEp) {
            endpoint = candidateEp;
          } else {
            return `Cannot resolve '${target}' to an endpoint. Peer was not found in mesh scan. Specify an endpoint directly (e.g. /mesh pair 192.0.2.50:7100).`;
          }
        }

        const res = await client.request<MeshPairResult>("meshPair", {
          endpoint,
        });

        if (res.status === "established" && res.peer) {
          return (
            `🤝 ${formatter.bold("Fleet Mesh Pairing Established!")}\n\n` +
            `- **Peer**: ${formatter.code(res.peer.alias)} (${formatter.code(res.peer.node_urn)})\n` +
            `- **Tier**: ${res.peer.trust_tier}\n` +
            `- **Node ID**: ${formatter.code(res.peer.node_id)}`
          );
        } else if (res.status === "pending_consent" && res.candidate_peer) {
          return (
            `🔒 ${formatter.bold("Mesh Pairing Quarantined at Consent Gate")}\n\n` +
            `- **Candidate**: ${formatter.code(res.candidate_peer.alias)} (${formatter.code(res.candidate_peer.node_urn)})\n` +
            `- **Node ID**: ${formatter.code(res.candidate_peer.node_id)}\n` +
            `- **SAS PIN**: ${formatter.code(res.sas_code ?? "N/A")}\n\n` +
            `Approve with: \`/mesh approve ${res.candidate_peer.node_id} [worker|director|admin]\`\n` +
            `Reject with: \`/mesh reject ${res.candidate_peer.node_id}\``
          );
        }
        return `Pairing outcome: ${JSON.stringify(res)}`;
      }

      case "approve": {
        const targetId = rest[0];
        const tier = parseMeshTier(rest, "worker", 1);
        if (!targetId) {
          return `Usage: /mesh approve <node_id|alias> [tier]`;
        }
        const res = (await client.request("meshApproveConsent", {
          node_id: targetId,
          tier,
        })) as { tool_consent?: { tool_name?: string } } | null | undefined;
        if (res && res.tool_consent) {
          return `Consent granted for tool '${res.tool_consent.tool_name ?? "unknown"}' from '${targetId}'.`;
        }
        return `Approved and pinned peer '${targetId}' with tier '${tier}'.`;
      }

      case "reject": {
        const targetId = rest[0];
        if (!targetId) {
          return `Usage: /mesh reject <node_id|alias>`;
        }
        const res = (await client.request("meshRejectConsent", {
          node_id: targetId,
        })) as { tool_consent?: { tool_name?: string } } | null | undefined;
        if (res && res.tool_consent) {
          return `Consent denied for tool '${res.tool_consent.tool_name ?? "unknown"}' from '${targetId}'.`;
        }
        return `Rejected peer '${targetId}'.`;
      }

      case "block": {
        const targetId = rest[0];
        if (!targetId) {
          return `Usage: /mesh block <node_id|alias>`;
        }
        await client.request("meshBlock", { identifier: targetId });
        return `Blocked peer '${targetId}'.`;
      }

      case "unblock": {
        const targetId = rest[0];
        const tier = parseMeshTier(rest, "worker", 1);
        if (!targetId) {
          return `Usage: /mesh unblock <node_id|alias> [--tier <tier>]`;
        }
        await client.request("meshUnblock", {
          identifier: targetId,
          tier,
        });
        return `Unblocked peer '${targetId}' with tier '${tier}'.`;
      }

      case "remove":
      case "unpair": {
        const targetId = rest[0];
        if (!targetId) {
          return `Usage: /mesh remove <node_id|alias>`;
        }
        const res = (await client.request("meshRemovePeer", {
          identifier: targetId,
        })) as { peer?: { alias?: string } } | null | undefined;
        const alias = res?.peer?.alias ?? targetId;
        return (
          `🗑 ${formatter.bold("Peer removed")}\n\n` +
          `${formatter.code(alias)} — unpinned and removed from the registry.\n` +
          `The next encounter re-enters the Consent Gate.`
        );
      }

      case "set-tier": {
        const targetId = rest[0];
        const tier = rest[1];
        if (!targetId || !tier) {
          return `Usage: /mesh set-tier <node_id|alias> <worker|director|admin>`;
        }
        await client.request("meshSetTier", { identifier: targetId, tier });
        return `Peer '${targetId}' is now '${tier}'.`;
      }

      case "id": {
        const res = await client.request<MeshStatusResult>("meshStatus", {});
        return `Node alias: ${formatter.code(res.alias)}\nNode URN: ${formatter.code(res.node_urn)}`;
      }

      default:
        return `Usage: ${MESH_USAGE}`;
    }
  } catch (err: unknown) {
    return formatError(
      "Mesh command failed",
      err instanceof Error ? err.message : String(err),
    );
  }
}

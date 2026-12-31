import type { MeshDiscoveredPeer } from "../../protocol/payloads.js";
import {
  sanitizeAlias,
  sanitizeDetail,
  sanitizeTerminalText,
} from "../../sanitize.js";
import type { IpcTarget } from "../commandBridge.js";
import {
  findMeshCommand,
  MESH_USAGE,
  meshPositionals,
  parseMeshProjectsFlag,
  parseMeshTier,
  parseProjectsList,
} from "../../mesh/commandSpec.js";
import {
  findDiscoveredPeer,
  formatAllowedProjects,
  formatMeshPeersMarkdown,
  formatMeshPendingMarkdown,
  formatMeshScanMarkdown,
  formatMeshStatusMarkdown,
  normalizeMeshDiscovered,
  normalizeMeshPeers,
  normalizeMeshPending,
  normalizeMeshRejections,
  resolveDiscoveredEndpoint,
} from "../../mesh/format.js";

export interface MeshBridgeFormatter {
  bold(text: string): string;
  code(text: string): string;
}

/** Keyed-only receiver (#998): params drift fails typecheck. */
export type MeshRpcClient = IpcTarget;

export async function handleGatewayMesh(
  args: string,
  client: MeshRpcClient,
  formatter: MeshBridgeFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const trimmed = args.trim();
  const [subcommand, ...rest] = trimmed ? trimmed.split(/\s+/) : ["status"];
  const sub = (subcommand || "status").toLowerCase();
  const canonical = findMeshCommand(sub)?.name ?? sub;
  const positional = meshPositionals(rest);

  try {
    switch (canonical) {
      case "status": {
        const res = await client.request("meshStatus", {});
        return formatMeshStatusMarkdown(res, formatter);
      }

      case "peers": {
        const tierFlag = rest.indexOf("--tier");
        const tier =
          tierFlag >= 0 &&
          rest[tierFlag + 1] &&
          !rest[tierFlag + 1].startsWith("--")
            ? rest[tierFlag + 1]
            : undefined;
        const filter = rest.includes("--blocked")
          ? "blocked"
          : rest.includes("--approved")
            ? "approved"
            : undefined;
        // The daemon owns the approved/blocked aliases and the tier parse.
        const params: { filter?: string; tier?: string } = {};
        if (filter) params.filter = filter;
        if (tier) params.tier = tier;
        const res = await client.request("meshPeers", params);
        return formatMeshPeersMarkdown(normalizeMeshPeers(res), (s) =>
          formatter.code(s),
        );
      }

      case "scan": {
        const res = await client.request("meshScan", {});
        const discoveryState = Array.isArray(res)
          ? undefined
          : res?.discovery_state;
        const meshEnabled = Array.isArray(res) ? undefined : res?.mesh_enabled;
        return formatMeshScanMarkdown(
          normalizeMeshDiscovered(res),
          (s) => formatter.code(s),
          normalizeMeshRejections(res),
          discoveryState,
          meshEnabled,
        );
      }

      case "pending": {
        const res = await client.request("meshPending", {});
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
            const scanRes = await client.request("meshScan", {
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

        const res = await client.request("meshPair", {
          endpoint,
        });

        if (res.status === "established" && res.peer) {
          return (
            `🤝 ${formatter.bold("Fleet Mesh Pairing Established!")}\n\n` +
            `- **Peer**: ${formatter.code(sanitizeAlias(res.peer.alias))} (${formatter.code(res.peer.node_urn)})\n` +
            `- **Tier**: ${res.peer.trust_tier}\n` +
            `- **Node ID**: ${formatter.code(res.peer.node_id)}`
          );
        } else if (res.status === "pending_consent" && res.candidate_peer) {
          return (
            `🔒 ${formatter.bold("Mesh Pairing Quarantined at Consent Gate")}\n\n` +
            `- **Candidate**: ${formatter.code(sanitizeAlias(res.candidate_peer.alias))} (${formatter.code(res.candidate_peer.node_urn)})\n` +
            `- **Node ID**: ${formatter.code(res.candidate_peer.node_id)}\n` +
            `- **SAS PIN**: ${formatter.code(res.sas_code ?? "N/A")}\n\n` +
            `Approve with: \`/mesh approve ${res.candidate_peer.node_id} [worker|director|admin]\`\n` +
            `Reject with: \`/mesh reject ${res.candidate_peer.node_id}\``
          );
        }
        return `Pairing outcome: ${sanitizeDetail(JSON.stringify(res))}`;
      }

      case "approve": {
        const targetId = positional[0];
        const tier = parseMeshTier(rest, "worker", 1);
        const projects = parseMeshProjectsFlag(rest);
        if (!targetId) {
          return `Usage: /mesh approve <node_id|alias> [--tier <tier>] [--projects <p1,p2|*|none>]`;
        }
        const params: { node_id: string; tier: string; projects?: string[] } = {
          node_id: targetId,
          tier,
        };
        if (projects !== undefined) params.projects = projects;
        const res = await client.request("meshApproveConsent", params);
        if (res?.tool_consent) {
          return `Consent granted for tool '${sanitizeDetail(sanitizeTerminalText(res.tool_consent.tool_name ?? "unknown"))}' from '${targetId}'.`;
        }
        const scope = res?.peer
          ? ` (projects: ${formatAllowedProjects(res.peer.allowed_projects)})`
          : "";
        return `Approved and pinned peer '${targetId}' with tier '${tier}'${scope}.`;
      }

      case "reject": {
        const targetId = rest[0];
        if (!targetId) {
          return `Usage: /mesh reject <node_id|alias>`;
        }
        const res = await client.request("meshRejectConsent", {
          node_id: targetId,
        });
        if (res?.tool_consent) {
          return `Consent denied for tool '${sanitizeDetail(sanitizeTerminalText(res.tool_consent.tool_name ?? "unknown"))}' from '${targetId}'.`;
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
        const targetId = positional[0];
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

      case "remove": {
        const targetId = positional[0];
        if (!targetId) {
          return `Usage: /mesh remove <node_id|alias>`;
        }
        const res = await client.request("meshRemovePeer", {
          identifier: targetId,
        });
        const alias = res.peer?.alias ?? targetId;
        return (
          `🗑 ${formatter.bold("Peer removed")}\n\n` +
          `${formatter.code(sanitizeAlias(alias))} — unpinned and removed from the registry.\n` +
          `The next encounter re-enters the Consent Gate.`
        );
      }

      case "set-tier": {
        const targetId = positional[0];
        const tier = positional[1];
        if (!targetId || !tier) {
          return `Usage: /mesh set-tier <node_id|alias> <worker|director|admin>`;
        }
        await client.request("meshSetTier", { identifier: targetId, tier });
        return `Peer '${targetId}' is now '${tier}'.`;
      }

      case "set-projects": {
        const targetId = positional[0];
        const projects = rest.includes("--clear")
          ? []
          : positional[1] !== undefined
            ? parseProjectsList(positional.slice(1).join(","))
            : undefined;
        if (!targetId || projects === undefined) {
          return `Usage: /mesh set-projects <node_id|alias> <p1,p2|*|none|--clear>`;
        }
        const res = await client.request("meshSetProjects", {
          identifier: targetId,
          projects,
        });
        const shown = formatAllowedProjects(
          res.peer?.allowed_projects ?? projects,
        );
        return `Peer '${sanitizeAlias(res.peer?.alias ?? targetId)}' allowed projects updated to: ${shown}.`;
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

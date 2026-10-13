import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GRAY,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type { CliCommand, CliContext } from "../types.js";

export const meshCommand: CliCommand = {
  name: "/mesh",
  section: "Tools & Extensions",
  description:
    "Inspect fleet mesh status, discover peers, and manage trust tiers",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const trimmed = args.trim();
    const [subcommand, ...rest] = trimmed ? trimmed.split(/\s+/) : ["status"];
    const sub = (subcommand || "status").toLowerCase();

    try {
      switch (sub) {
        case "status": {
          ctx.startSpinner("Querying fleet mesh status...");
          const res = (await ctx.client.call("meshStatus", {})) as {
            enabled: boolean;
            node_id: string;
            node_urn: string;
            alias: string;
            bind_addr: string;
            listen_port: number;
            active_peer_count: number;
            pending_consent_count: number;
            pinned_peer_count: number;
            discovery_enabled?: boolean;
            discovered_peer_count?: number;
            bridge_active_peer_count?: number;
            bridge_forwarded_event_count?: number;
            bridge_received_event_count?: number;
          };
          ctx.stopSpinner();

          console.log(
            `\n${FG_ORANGE}${BOLD}Fleet Mesh Topology Status${RESET}\n`,
          );
          console.log(
            `  ${BOLD}Node Alias:${RESET}       ${FG_CYAN}${res.alias}${RESET}`,
          );
          console.log(
            `  ${BOLD}Node URN:${RESET}         ${FG_GRAY}${res.node_urn}${RESET}`,
          );
          console.log(
            `  ${BOLD}Listen Socket:${RESET}    ${res.bind_addr}:${res.listen_port}`,
          );
          console.log(
            `  ${BOLD}Active Peers:${RESET}     ${FG_GREEN}${res.active_peer_count}${RESET} connected`,
          );
          console.log(
            `  ${BOLD}Pinned Peers:${RESET}     ${res.pinned_peer_count}`,
          );
          if (res.pending_consent_count > 0) {
            console.log(
              `  ${BOLD}Consent Gate:${RESET}     ${FG_YELLOW}${res.pending_consent_count} pending approval${RESET}`,
            );
          }
          if (res.discovery_enabled) {
            console.log(
              `  ${BOLD}LAN Discovery:${RESET}    ${res.discovered_peer_count ?? 0} discovered`,
            );
          }
          if (res.bridge_forwarded_event_count !== undefined) {
            console.log(
              `  ${BOLD}Event Bus Bridge:${RESET} ${res.bridge_active_peer_count ?? 0} attached, ${res.bridge_forwarded_event_count} fwd, ${res.bridge_received_event_count} recv`,
            );
          }
          console.log();
          break;
        }

        case "peers": {
          ctx.startSpinner("Fetching trusted mesh peers...");
          const res = (await ctx.client.call("meshPeers", {})) as
            | {
                peers: Array<{
                  node_id: string;
                  node_urn: string;
                  alias: string;
                  trust_tier: string;
                  endpoints: string[];
                  allowed_projects: string[];
                  last_seen_at: number;
                }>;
              }
            | Array<{
                node_id: string;
                node_urn: string;
                alias: string;
                trust_tier: string;
                endpoints: string[];
                allowed_projects: string[];
                last_seen_at: number;
              }>;
          ctx.stopSpinner();

          const peers = Array.isArray(res) ? res : ((res as any)?.peers ?? []);
          if (peers.length === 0) {
            console.log(
              `\n${DIM}No mesh peers registered in mesh_peers.json.${RESET}\n`,
            );
          } else {
            console.log(
              `\n${FG_ORANGE}${BOLD}Trusted Mesh Peers${RESET} ${DIM}(${peers.length} peers)${RESET}\n`,
            );
            for (const peer of peers) {
              const tierColor =
                peer.trust_tier === "admin"
                  ? FG_RED
                  : peer.trust_tier === "director"
                    ? FG_ORANGE
                    : peer.trust_tier === "worker"
                      ? FG_GREEN
                      : FG_GRAY;
              const projs = peer.allowed_projects.join(", ") || "*";
              console.log(
                `  ${FG_WHITE}${BOLD}${peer.alias}${RESET} [${tierColor}${peer.trust_tier.toUpperCase()}${RESET}] ${DIM}(${peer.node_urn})${RESET}`,
              );
              console.log(
                `    ${DIM}Endpoints:${RESET} ${peer.endpoints.join(", ") || "none"} | ${DIM}Projects:${RESET} ${projs}`,
              );
            }
            console.log();
          }
          break;
        }

        case "scan": {
          ctx.startSpinner("Scanning local network for mesh peers...");
          const res = (await ctx.client.call("meshScan", {})) as
            | {
                discovered: Array<{
                  alias: string;
                  node_id: string;
                  node_urn: string;
                  endpoint: string;
                  capabilities: string[];
                }>;
              }
            | Array<{
                alias: string;
                node_id: string;
                node_urn: string;
                endpoint: string;
                capabilities: string[];
              }>;
          ctx.stopSpinner();

          const discovered = Array.isArray(res)
            ? res
            : ((res as any)?.discovered ?? []);
          if (discovered.length === 0) {
            console.log(
              `\n${DIM}No active peers discovered on local subnet.${RESET}\n`,
            );
          } else {
            console.log(
              `\n${FG_GREEN}${BOLD}Discovered Mesh Candidates${RESET} ${DIM}(${discovered.length} found)${RESET}\n`,
            );
            for (const p of discovered) {
              console.log(
                `  ${FG_CYAN}${BOLD}${p.alias}${RESET} @ ${p.endpoint} ${DIM}(${p.node_urn})${RESET}`,
              );
              if (p.capabilities && p.capabilities.length > 0) {
                console.log(
                  `    ${DIM}Caps:${RESET} ${p.capabilities.join(", ")}`,
                );
              }
            }
            console.log();
          }
          break;
        }

        case "pending": {
          ctx.startSpinner("Checking pending Consent Gate candidates...");
          const res = (await ctx.client.call("meshPending", {})) as
            | {
                pending: Array<{
                  candidate_peer: {
                    alias: string;
                    node_urn: string;
                    node_id: string;
                  };
                  sas_code: string;
                  remote_addr: string;
                  created_at: number;
                }>;
              }
            | Array<{
                candidate_peer: {
                  alias: string;
                  node_urn: string;
                  node_id: string;
                };
                sas_code: string;
                remote_addr: string;
                created_at: number;
              }>;
          ctx.stopSpinner();

          const pending = Array.isArray(res)
            ? res
            : ((res as any)?.pending ?? []);
          if (pending.length === 0) {
            console.log(
              `\n${DIM}No pending peers waiting at the Consent Gate.${RESET}\n`,
            );
          } else {
            console.log(
              `\n${FG_YELLOW}${BOLD}Pending Consent Gate Authorizations${RESET}\n`,
            );
            for (const item of pending) {
              console.log(
                `  ${FG_WHITE}${BOLD}${item.candidate_peer.alias}${RESET} (Addr: ${item.remote_addr})`,
              );
              console.log(
                `    ${FG_ORANGE}${BOLD}SAS PIN:${RESET} ${item.sas_code} | ${DIM}Node ID:${RESET} ${item.candidate_peer.node_id}`,
              );
              console.log(
                `    ${DIM}Approve with:${RESET} /mesh approve ${item.candidate_peer.node_id} [worker|director|admin]`,
              );
            }
            console.log();
          }
          break;
        }

        case "approve": {
          const targetId = rest[0];
          const tier = rest[1] || "worker";
          if (!targetId) {
            console.log(
              `\n${FG_YELLOW}Usage: /mesh approve <node_id|alias> [tier]${RESET}\n`,
            );
            break;
          }
          ctx.startSpinner(
            `Approving node '${targetId}' with tier '${tier}'...`,
          );
          const res = await ctx.client.call("meshApproveConsent", {
            node_id: targetId,
            tier,
          });
          ctx.stopSpinner();
          console.log(
            `\n${FG_GREEN}Approved and pinned peer '${targetId}'.${RESET}\n`,
          );
          break;
        }

        case "reject": {
          const targetId = rest[0];
          if (!targetId) {
            console.log(
              `\n${FG_YELLOW}Usage: /mesh reject <node_id|alias>${RESET}\n`,
            );
            break;
          }
          ctx.startSpinner(`Rejecting node '${targetId}'...`);
          await ctx.client.call("meshRejectConsent", { node_id: targetId });
          ctx.stopSpinner();
          console.log(`\n${FG_YELLOW}Rejected peer '${targetId}'.${RESET}\n`);
          break;
        }

        case "block": {
          const targetId = rest[0];
          if (!targetId) {
            console.log(
              `\n${FG_YELLOW}Usage: /mesh block <node_id|alias>${RESET}\n`,
            );
            break;
          }
          ctx.startSpinner(`Blocking peer '${targetId}'...`);
          await ctx.client.call("meshBlock", { identifier: targetId });
          ctx.stopSpinner();
          console.log(`\n${FG_RED}Blocked peer '${targetId}'.${RESET}\n`);
          break;
        }

        case "unblock": {
          const targetId = rest[0];
          const tier = rest[1] || "worker";
          if (!targetId) {
            console.log(
              `\n${FG_YELLOW}Usage: /mesh unblock <node_id|alias> [tier]${RESET}\n`,
            );
            break;
          }
          ctx.startSpinner(`Unblocking peer '${targetId}'...`);
          await ctx.client.call("meshUnblock", { identifier: targetId, tier });
          ctx.stopSpinner();
          console.log(`\n${FG_GREEN}Unblocked peer '${targetId}'.${RESET}\n`);
          break;
        }

        default:
          console.log(
            `\n${FG_YELLOW}Usage: /mesh [status|peers|scan|pending|approve <id>|reject <id>|block <id>|unblock <id>]${RESET}\n`,
          );
      }
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}Mesh command failed: ${err}${RESET}`);
    }

    ctx.rl.prompt();
  },
};

export const meshCommands: CliCommand[] = [meshCommand];

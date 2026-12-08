import { FG_RED, FG_YELLOW, RESET } from "../../colors.js";
import type { CliCommand, CliContext } from "../types.js";
import {
  handleMeshPair,
  handleMeshPeers,
  handleMeshScan,
  handleMeshStatus,
} from "./meshActions.js";
import {
  handleMeshApprove,
  handleMeshBlock,
  handleMeshPending,
  handleMeshReject,
  handleMeshRemove,
  handleMeshSetProjects,
  handleMeshSetTier,
  handleMeshUnblock,
} from "./meshPeerActions.js";
import {
  findMeshCommand,
  MESH_USAGE,
  meshPositionals,
  parseMeshProjectsFlag,
  parseMeshTier,
  parseProjectsList,
} from "../../mesh/commandSpec.js";

export const meshCommand: CliCommand = {
  name: "/mesh",
  section: "Tools & Extensions",
  description:
    "Inspect fleet mesh status, discover peers, initiate pairing, and manage trust tiers",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const trimmed = args.trim();
    const [subcommand, ...rest] = trimmed ? trimmed.split(/\s+/) : ["status"];
    const sub = (subcommand || "status").toLowerCase();
    const canonical = findMeshCommand(sub)?.name ?? sub;
    const positional = meshPositionals(rest);

    try {
      switch (canonical) {
        case "status":
          await handleMeshStatus(ctx);
          break;
        case "peers":
          await handleMeshPeers(ctx, rest);
          break;
        case "scan":
          await handleMeshScan(ctx, rest);
          break;
        case "pending":
          await handleMeshPending(ctx);
          break;
        case "pair":
          await handleMeshPair(positional[0], ctx);
          break;
        case "approve":
          await handleMeshApprove(
            positional[0],
            parseMeshTier(rest, "worker", 1),
            ctx,
            parseMeshProjectsFlag(rest),
          );
          break;
        case "reject":
          await handleMeshReject(positional[0], ctx);
          break;
        case "block":
          await handleMeshBlock(positional[0], ctx);
          break;
        case "unblock":
          await handleMeshUnblock(
            positional[0],
            parseMeshTier(rest, "worker", 1),
            ctx,
          );
          break;
        case "remove":
          await handleMeshRemove(positional[0], ctx);
          break;
        case "set-tier":
          await handleMeshSetTier(positional[0], positional[1], ctx);
          break;
        case "set-projects": {
          const projects = rest.includes("--clear")
            ? []
            : positional[1] !== undefined
              ? parseProjectsList(positional.slice(1).join(","))
              : undefined;
          await handleMeshSetProjects(positional[0], projects, ctx);
          break;
        }
        default:
          console.log(`\n${FG_YELLOW}Usage: ${MESH_USAGE}${RESET}\n`);
      }
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}Mesh command failed: ${err}${RESET}`);
    }

    ctx.rl?.prompt?.();
  },
};

export const meshCommands: CliCommand[] = [meshCommand];

import { FG_RED, FG_YELLOW, RESET } from "../../colors.js";
import type { CliCommand, CliContext } from "../types.js";
import {
  handleMeshApprove,
  handleMeshBlock,
  handleMeshPair,
  handleMeshPeers,
  handleMeshPending,
  handleMeshReject,
  handleMeshRemove,
  handleMeshScan,
  handleMeshSetTier,
  handleMeshStatus,
  handleMeshUnblock,
} from "./meshActions.js";
import { MESH_USAGE, parseMeshTier } from "../../mesh/commandSpec.js";

export const meshCommand: CliCommand = {
  name: "/mesh",
  section: "Tools & Extensions",
  description:
    "Inspect fleet mesh status, discover peers, initiate pairing, and manage trust tiers",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const trimmed = args.trim();
    const [subcommand, ...rest] = trimmed ? trimmed.split(/\s+/) : ["status"];
    const sub = (subcommand || "status").toLowerCase();

    try {
      switch (sub) {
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
          await handleMeshPair(rest[0], ctx);
          break;
        case "approve":
          await handleMeshApprove(
            rest[0],
            parseMeshTier(rest, "worker", 1),
            ctx,
          );
          break;
        case "reject":
          await handleMeshReject(rest[0], ctx);
          break;
        case "block":
          await handleMeshBlock(rest[0], ctx);
          break;
        case "unblock":
          await handleMeshUnblock(
            rest[0],
            parseMeshTier(rest, "worker", 1),
            ctx,
          );
          break;
        case "remove":
        case "unpair":
          await handleMeshRemove(rest[0], ctx);
          break;
        case "set-tier":
          await handleMeshSetTier(rest[0], rest[1], ctx);
          break;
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

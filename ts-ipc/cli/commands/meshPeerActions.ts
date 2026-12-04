import { DIM, FG_GREEN, FG_RED, FG_YELLOW, RESET } from "../../colors.js";
import type { CliContext } from "../types.js";

export async function handleMeshApprove(
  targetId: string | undefined,
  tier: string = "worker",
  ctx: CliContext,
): Promise<void> {
  if (!targetId) {
    console.log(
      `\n${FG_YELLOW}Usage: /mesh approve <node_id|alias> [--tier <tier>]${RESET}\n`,
    );
    return;
  }
  ctx.startSpinner(`Approving node '${targetId}' with tier '${tier}'...`);
  const res = await ctx.client.call("meshApproveConsent", {
    node_id: targetId,
    tier,
  });
  ctx.stopSpinner();
  if (
    res &&
    typeof res === "object" &&
    "tool_consent" in res &&
    res.tool_consent
  ) {
    const req = res.tool_consent as { tool_name?: string };
    console.log(
      `\n${FG_GREEN}Consent granted${RESET} for tool '${req.tool_name ?? "unknown"}' from '${targetId}'.\n`,
    );
    return;
  }
  console.log(`\n${FG_GREEN}Approved and pinned peer '${targetId}'.${RESET}\n`);
}

export async function handleMeshReject(
  targetId: string | undefined,
  ctx: CliContext,
): Promise<void> {
  if (!targetId) {
    console.log(`\n${FG_YELLOW}Usage: /mesh reject <node_id|alias>${RESET}\n`);
    return;
  }
  ctx.startSpinner(`Rejecting node '${targetId}'...`);
  const res = await ctx.client.call("meshRejectConsent", { node_id: targetId });
  ctx.stopSpinner();
  if (
    res &&
    typeof res === "object" &&
    "tool_consent" in res &&
    res.tool_consent
  ) {
    const req = res.tool_consent as { tool_name?: string };
    console.log(
      `\n${FG_YELLOW}Consent denied${RESET} for tool '${req.tool_name ?? "unknown"}' from '${targetId}'.\n`,
    );
    return;
  }
  console.log(`\n${FG_YELLOW}Rejected peer '${targetId}'.${RESET}\n`);
}

export async function handleMeshBlock(
  targetId: string | undefined,
  ctx: CliContext,
): Promise<void> {
  if (!targetId) {
    console.log(`\n${FG_YELLOW}Usage: /mesh block <node_id|alias>${RESET}\n`);
    return;
  }
  ctx.startSpinner(`Blocking peer '${targetId}'...`);
  await ctx.client.call("meshBlock", { identifier: targetId });
  ctx.stopSpinner();
  console.log(`\n${FG_RED}Blocked peer '${targetId}'.${RESET}\n`);
}

export async function handleMeshUnblock(
  targetId: string | undefined,
  tier: string = "worker",
  ctx: CliContext,
): Promise<void> {
  if (!targetId) {
    console.log(
      `\n${FG_YELLOW}Usage: /mesh unblock <node_id|alias> [--tier <tier>]${RESET}\n`,
    );
    return;
  }
  ctx.startSpinner(`Unblocking peer '${targetId}'...`);
  await ctx.client.call("meshUnblock", { identifier: targetId, tier });
  ctx.stopSpinner();
  console.log(
    `\n${FG_GREEN}Unblocked peer '${targetId}' at tier '${tier}'.${RESET}\n`,
  );
}

export async function handleMeshRemove(
  targetId: string | undefined,
  ctx: CliContext,
): Promise<void> {
  if (!targetId) {
    console.log(`\n${FG_YELLOW}Usage: /mesh remove <node_id|alias>${RESET}\n`);
    return;
  }
  ctx.startSpinner(`Removing peer '${targetId}'...`);
  const res = (await ctx.client.call("meshRemovePeer", {
    identifier: targetId,
  })) as { status?: string; peer?: { alias?: string } };
  ctx.stopSpinner();
  const alias = res?.peer?.alias ?? targetId;
  console.log(
    `\n${FG_GREEN}Unpinned and removed peer '${alias}' from the registry.${RESET}\n` +
      `${DIM}The next encounter will re-enter the Consent Gate.${RESET}\n`,
  );
}

export async function handleMeshSetTier(
  targetId: string | undefined,
  tier: string | undefined,
  ctx: CliContext,
): Promise<void> {
  if (!targetId || !tier) {
    console.log(
      `\n${FG_YELLOW}Usage: /mesh set-tier <node_id|alias> <worker|director|admin>${RESET}\n`,
    );
    return;
  }
  ctx.startSpinner(`Setting '${targetId}' to tier '${tier}'...`);
  await ctx.client.call("meshSetTier", { identifier: targetId, tier });
  ctx.stopSpinner();
  console.log(`\n${FG_GREEN}Peer '${targetId}' is now '${tier}'.${RESET}\n`);
}

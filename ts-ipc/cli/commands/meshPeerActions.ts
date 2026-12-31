import {
  BOLD,
  DIM,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type { CliContext } from "../types.js";
import {
  sanitizeAlias,
  sanitizeDetail,
  sanitizeTerminalText,
} from "../../sanitize.js";
import {
  formatAllowedProjects,
  normalizeMeshPending,
} from "../../mesh/format.js";

export async function handleMeshPending(ctx: CliContext): Promise<void> {
  ctx.startSpinner("Checking pending Consent Gate candidates...");
  const res = await ctx.client.call("meshPending", {});
  ctx.stopSpinner();

  const pending = normalizeMeshPending(res);
  if (pending.length === 0) {
    console.log(
      `\n${DIM}No pending peers waiting at the Consent Gate.${RESET}\n`,
    );
    return;
  }

  console.log(
    `\n${FG_YELLOW}${BOLD}Pending Consent Gate Authorizations${RESET}\n`,
  );
  for (const item of pending) {
    console.log(
      `  ${FG_WHITE}${BOLD}${sanitizeAlias(sanitizeTerminalText(item.candidate_peer.alias))}${RESET} (Addr: ${item.remote_addr})`,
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

export async function handleMeshApprove(
  targetId: string | undefined,
  tier: string = "worker",
  ctx: CliContext,
  projects?: string[],
): Promise<void> {
  if (!targetId) {
    console.log(
      `\n${FG_YELLOW}Usage: /mesh approve <node_id|alias> [--tier <tier>] [--projects <p1,p2|*|none>]${RESET}\n`,
    );
    return;
  }
  ctx.startSpinner(`Approving node '${targetId}' with tier '${tier}'...`);
  const params: { node_id: string; tier: string; projects?: string[] } = {
    node_id: targetId,
    tier,
  };
  if (projects !== undefined) params.projects = projects;
  const res = await ctx.client.call("meshApproveConsent", params);
  ctx.stopSpinner();
  if (
    res &&
    typeof res === "object" &&
    "tool_consent" in res &&
    res.tool_consent
  ) {
    const req = res.tool_consent as { tool_name?: string };
    console.log(
      `\n${FG_GREEN}Consent granted${RESET} for tool '${sanitizeDetail(sanitizeTerminalText(req.tool_name ?? "unknown"))}' from '${targetId}'.\n`,
    );
    return;
  }
  const peer =
    res && typeof res === "object" && "peer" in res
      ? (res.peer as { allowed_projects?: string[] })
      : undefined;
  const scopeNote = peer
    ? ` (projects: ${formatAllowedProjects(peer.allowed_projects)})`
    : "";
  console.log(
    `\n${FG_GREEN}Approved and pinned peer '${targetId}'${scopeNote}.${RESET}\n`,
  );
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
      `\n${FG_YELLOW}Consent denied${RESET} for tool '${sanitizeDetail(sanitizeTerminalText(req.tool_name ?? "unknown"))}' from '${targetId}'.\n`,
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
    `\n${FG_GREEN}Unpinned and removed peer '${sanitizeAlias(sanitizeTerminalText(alias))}' from the registry.${RESET}\n` +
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

export async function handleMeshSetProjects(
  targetId: string | undefined,
  projects: string[] | undefined,
  ctx: CliContext,
): Promise<void> {
  if (!targetId || projects === undefined) {
    console.log(
      `\n${FG_YELLOW}Usage: /mesh set-projects <node_id|alias> <p1,p2|*|none|--clear>${RESET}\n`,
    );
    return;
  }
  ctx.startSpinner(`Updating allowed projects for '${targetId}'...`);
  const res = (await ctx.client.call("meshSetProjects", {
    identifier: targetId,
    projects,
  })) as { peer?: { alias?: string; allowed_projects?: string[] } };
  ctx.stopSpinner();
  const alias = res?.peer?.alias ?? targetId;
  const shown = formatAllowedProjects(res?.peer?.allowed_projects ?? projects);
  console.log(
    `\n${FG_GREEN}Peer '${sanitizeAlias(sanitizeTerminalText(alias))}' allowed projects updated to: ${shown}.${RESET}\n`,
  );
}

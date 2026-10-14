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
import type { CliContext } from "../types.js";

export async function handleMeshStatus(ctx: CliContext): Promise<void> {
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

  console.log(`\n${FG_ORANGE}${BOLD}Fleet Mesh Topology Status${RESET}\n`);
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
  console.log(`  ${BOLD}Pinned Peers:${RESET}     ${res.pinned_peer_count}`);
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
}

export async function handleMeshPeers(ctx: CliContext): Promise<void> {
  ctx.startSpinner("Fetching trusted mesh peers...");
  const res = (await ctx.client.call("meshPeers", {})) as
    { peers: Array<any> } | Array<any>;
  ctx.stopSpinner();

  const peers = Array.isArray(res) ? res : ((res as any)?.peers ?? []);
  if (peers.length === 0) {
    console.log(
      `\n${DIM}No mesh peers registered in mesh_peers.json.${RESET}\n`,
    );
    return;
  }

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
    const projs = peer.allowed_projects?.join(", ") || "*";
    console.log(
      `  ${FG_WHITE}${BOLD}${peer.alias}${RESET} [${tierColor}${String(peer.trust_tier).toUpperCase()}${RESET}] ${DIM}(${peer.node_urn})${RESET}`,
    );
    console.log(
      `    ${DIM}Endpoints:${RESET} ${peer.endpoints?.join(", ") || "none"} | ${DIM}Projects:${RESET} ${projs}`,
    );
  }
  console.log();
}

export async function handleMeshScan(
  ctx: CliContext,
  args: string[] = [],
): Promise<void> {
  const probe = !args.includes("--no-probe");
  const timeoutIdx = args.indexOf("--timeout");
  const timeoutMs =
    timeoutIdx >= 0 ? Number(args[timeoutIdx + 1]) || undefined : undefined;
  ctx.startSpinner(
    probe
      ? "Scanning local network for mesh peers (probing reachability)..."
      : "Scanning local network for mesh peers (no probe)...",
  );
  const res = (await ctx.client.call("meshScan", {
    probe,
    timeout_ms: timeoutMs,
  })) as { discovered: Array<any> } | Array<any>;
  ctx.stopSpinner();

  const discovered = Array.isArray(res)
    ? res
    : ((res as any)?.discovered ?? []);
  if (discovered.length === 0) {
    console.log(
      `\n${DIM}No active peers discovered on local subnet.${RESET}\n`,
    );
    return;
  }

  console.log(
    `\n${FG_GREEN}${BOLD}Discovered Mesh Candidates${RESET} ${DIM}(${discovered.length} found)${RESET}\n`,
  );
  for (const p of discovered) {
    const ep = p.endpoints?.join(", ") || p.endpoint || "unknown";
    const reach =
      p.reachability === "verified_reachable"
        ? `${FG_GREEN}[REACHABLE]${RESET}`
        : p.reachability === "unreachable"
          ? `${FG_RED}[UNREACHABLE]${RESET}`
          : `${DIM}[UNCHECKED]${RESET}`;
    console.log(
      `  ${FG_CYAN}${BOLD}${p.alias}${RESET} ${reach} @ ${ep} ${DIM}(${p.node_urn})${RESET}`,
    );
    if (p.capabilities && p.capabilities.length > 0) {
      console.log(`    ${DIM}Caps:${RESET} ${p.capabilities.join(", ")}`);
    }
  }
  console.log();
}

export async function handleMeshPending(ctx: CliContext): Promise<void> {
  ctx.startSpinner("Checking pending Consent Gate candidates...");
  const res = (await ctx.client.call("meshPending", {})) as
    { pending: Array<any> } | Array<any>;
  ctx.stopSpinner();

  const pending = Array.isArray(res) ? res : ((res as any)?.pending ?? []);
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

export async function handleMeshPair(
  target: string | undefined,
  ctx: CliContext,
): Promise<void> {
  if (!target) {
    console.log(`\n${FG_YELLOW}Usage: /mesh pair <endpoint|alias>${RESET}\n`);
    return;
  }

  let endpoint = target;
  if (!target.includes(":")) {
    ctx.startSpinner(`Resolving alias '${target}' via mesh scan...`);
    let discovered: Array<any> = [];
    try {
      const scanRes = (await ctx.client.call("meshScan", {
        probe: false,
      })) as any;
      discovered = Array.isArray(scanRes)
        ? scanRes
        : (scanRes?.discovered ?? []);
    } catch {
      // ignore scan error on lookup
    }
    const match = discovered.find(
      (p: any) =>
        p.alias?.toLowerCase() === target.toLowerCase() ||
        p.node_id === target ||
        p.node_urn === target,
    );
    const candidateEp = match?.endpoints?.[0] || match?.endpoint;
    if (candidateEp) {
      endpoint = candidateEp;
    } else {
      ctx.stopSpinner();
      console.log(
        `\n${FG_RED}Cannot resolve '${target}' to an endpoint.${RESET}\n` +
          `${DIM}Peer was not found in mesh scan. Specify an endpoint directly (e.g. /mesh pair 192.168.1.50:7100).${RESET}\n`,
      );
      return;
    }
  }

  ctx.startSpinner(`Initiating mesh pairing with '${endpoint}'...`);
  const res = (await ctx.client.call("meshPair", { endpoint })) as {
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
  };
  ctx.stopSpinner();

  if (res.status === "established" && res.peer) {
    console.log(
      `\n${FG_GREEN}${BOLD}Mesh Pairing Established!${RESET}\n` +
        `  ${BOLD}Peer:${RESET}     ${FG_CYAN}${res.peer.alias}${RESET} (${res.peer.node_urn})\n` +
        `  ${BOLD}Tier:${RESET}     ${res.peer.trust_tier}\n` +
        `  ${BOLD}Node ID:${RESET}  ${res.peer.node_id}\n`,
    );
  } else if (res.status === "pending_consent" && res.candidate_peer) {
    console.log(
      `\n${FG_YELLOW}${BOLD}Mesh Pairing Quarantined at Consent Gate${RESET}\n` +
        `  ${BOLD}Candidate:${RESET} ${FG_CYAN}${res.candidate_peer.alias}${RESET} (${res.candidate_peer.node_urn})\n` +
        `  ${BOLD}Node ID:${RESET}   ${res.candidate_peer.node_id}\n` +
        `  ${BOLD}SAS PIN:${RESET}   ${FG_ORANGE}${BOLD}${res.sas_code}${RESET}\n\n` +
        `  ${DIM}Approve with:${RESET} /mesh approve ${res.candidate_peer.node_id} [worker|director|admin]\n` +
        `  ${DIM}Reject with:${RESET}  /mesh reject ${res.candidate_peer.node_id}\n`,
    );
  } else {
    console.log(
      `\n${FG_GREEN}Pairing outcome: ${JSON.stringify(res)}${RESET}\n`,
    );
  }
}

export async function handleMeshApprove(
  targetId: string | undefined,
  tier: string = "worker",
  ctx: CliContext,
): Promise<void> {
  if (!targetId) {
    console.log(
      `\n${FG_YELLOW}Usage: /mesh approve <node_id|alias> [tier]${RESET}\n`,
    );
    return;
  }
  ctx.startSpinner(`Approving node '${targetId}' with tier '${tier}'...`);
  await ctx.client.call("meshApproveConsent", { node_id: targetId, tier });
  ctx.stopSpinner();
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
  await ctx.client.call("meshRejectConsent", { node_id: targetId });
  ctx.stopSpinner();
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
      `\n${FG_YELLOW}Usage: /mesh unblock <node_id|alias> [tier]${RESET}\n`,
    );
    return;
  }
  ctx.startSpinner(`Unblocking peer '${targetId}'...`);
  await ctx.client.call("meshUnblock", { identifier: targetId, tier });
  ctx.stopSpinner();
  console.log(`\n${FG_GREEN}Unblocked peer '${targetId}'.${RESET}\n`);
}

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
import {
  sanitizeAlias,
  sanitizeDetail,
  sanitizeTerminalText,
} from "../../sanitize.js";
import type { CliContext } from "../types.js";
import { parsePositiveInt } from "../flagParser.js";
import type {
  BeaconRejectionSummary,
  MeshDiscoveredPeer,
} from "../../protocol/payloads.js";
import {
  findDiscoveredPeer,
  formatAllowedProjects,
  formatDiscoveredEndpoints,
  formatReachabilityLabel,
  normalizeMeshDiscovered,
  normalizeMeshPeers,
  normalizeMeshRejections,
  resolveDiscoveredEndpoint,
} from "../../mesh/format.js";

function logBeaconRejections(
  rejections: BeaconRejectionSummary[],
  heading: string,
): void {
  if (rejections.length === 0) return;
  console.log(`\n${FG_YELLOW}${BOLD}${heading} (${rejections.length})${RESET}`);
  for (const r of rejections) {
    console.log(
      `  ${FG_YELLOW}${sanitizeAlias(sanitizeTerminalText(r.alias))}${RESET} ${DIM}(${sanitizeTerminalText(r.fingerprint)}) [${r.reason} x${r.count}]${RESET}: ${sanitizeDetail(sanitizeTerminalText(r.detail))}`,
    );
  }
}

export async function handleMeshStatus(ctx: CliContext): Promise<void> {
  ctx.startSpinner("Querying fleet mesh status...");
  const res = await ctx.client.call("meshStatus", {});
  ctx.stopSpinner();

  console.log(`\n${FG_ORANGE}${BOLD}Fleet Mesh Topology Status${RESET}\n`);
  console.log(
    `  ${BOLD}Node Alias:${RESET}       ${FG_CYAN}${sanitizeAlias(sanitizeTerminalText(res.alias))}${RESET}`,
  );
  console.log(
    `  ${BOLD}Node URN:${RESET}         ${FG_GRAY}${res.node_urn}${RESET}`,
  );
  // #1299: never advertise an unbound socket as listening.
  const serverRunning =
    res.server_running ?? (res.enabled && res.listen_port !== undefined);
  if (!serverRunning) {
    console.log(
      `  ${BOLD}Mesh:${RESET}             ${FG_YELLOW}disabled${RESET} ${DIM}(mesh.enabled=false in ~/.kervan/config.json — no listener bound)${RESET}`,
    );
    console.log(`  ${BOLD}Listen Socket:${RESET}    ${DIM}(unbound)${RESET}`);
  } else {
    console.log(
      `  ${BOLD}Listen Socket:${RESET}    ${res.bind_addr ?? "?"}:${res.listen_port ?? "?"}`,
    );
  }
  console.log(
    `  ${BOLD}Active Peers:${RESET}     ${FG_GREEN}${res.active_peer_count}${RESET} connected`,
  );
  console.log(`  ${BOLD}Pinned Peers:${RESET}     ${res.pinned_peer_count}`);
  if (res.pending_consent_count > 0) {
    console.log(
      `  ${BOLD}Consent Gate:${RESET}     ${FG_YELLOW}${res.pending_consent_count} pending approval${RESET}`,
    );
  }
  const toolConsents = Array.isArray(res.pending_tool_consents)
    ? res.pending_tool_consents
    : [];
  if (toolConsents.length > 0) {
    console.log(
      `  ${BOLD}Tool Consents:${RESET}    ${FG_YELLOW}${toolConsents.length} awaiting operator decision${RESET}`,
    );
    for (const req of toolConsents) {
      console.log(
        `    ${FG_WHITE}${sanitizeDetail(sanitizeTerminalText(req.tool_name))}${RESET} ${DIM}from ${sanitizeDetail(sanitizeTerminalText(req.originating_node_id))} [${req.risk_tier}] ${sanitizeDetail(sanitizeTerminalText(req.command_summary))}${RESET}`,
      );
      console.log(
        `    ${DIM}Approve with:${RESET} /mesh approve ${req.request_id}`,
      );
      console.log(
        `    ${DIM}Reject with:${RESET}  /mesh reject ${req.request_id}`,
      );
    }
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
  const rejections = Array.isArray(res.beacon_rejections)
    ? res.beacon_rejections
    : [];
  logBeaconRejections(rejections, "Beacon Rejections");
  console.log();
}

export async function handleMeshPeers(
  ctx: CliContext,
  args: string[] = [],
): Promise<void> {
  ctx.startSpinner("Fetching trusted mesh peers...");
  const tierFlag = args.indexOf("--tier");
  const tier =
    tierFlag >= 0 && args[tierFlag + 1] && !args[tierFlag + 1].startsWith("--")
      ? args[tierFlag + 1]
      : undefined;
  const filter = args.includes("--blocked")
    ? "blocked"
    : args.includes("--approved")
      ? "approved"
      : undefined;
  // Let the daemon filter: it owns the approved/blocked aliases and the tier
  // parse, so the CLI and gateway cannot drift from it.
  const params: { filter?: string; tier?: string } = {};
  if (filter) params.filter = filter;
  if (tier) params.tier = tier;
  const res = await ctx.client.call("meshPeers", params);
  ctx.stopSpinner();

  const peers = normalizeMeshPeers(res);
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
    const projs = formatAllowedProjects(peer.allowed_projects);
    console.log(
      `  ${FG_WHITE}${BOLD}${sanitizeAlias(sanitizeTerminalText(peer.alias))}${RESET} [${tierColor}${String(peer.trust_tier).toUpperCase()}${RESET}] ${DIM}(${sanitizeDetail(sanitizeTerminalText(peer.node_urn))})${RESET}`,
    );
    console.log(
      `    ${DIM}Endpoints:${RESET} ${peer.endpoints?.map((e) => sanitizeDetail(sanitizeTerminalText(e))).join(", ") || "none"} | ${DIM}Projects:${RESET} ${projs}`,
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
  let timeoutMs: number | undefined;
  if (timeoutIdx >= 0) {
    const raw = args[timeoutIdx + 1];
    const parsed = raw !== undefined ? parsePositiveInt(raw) : null;
    if (parsed === null) {
      console.error(
        `\n${FG_YELLOW}Usage: /mesh scan [--no-probe] [--timeout <ms>] (expected a positive integer)${RESET}\n`,
      );
      return;
    }
    timeoutMs = parsed;
  }
  ctx.startSpinner(
    probe
      ? "Scanning local network for mesh peers (probing reachability)..."
      : "Scanning local network for mesh peers (no probe)...",
  );
  const res = await ctx.client.call("meshScan", {
    probe,
    timeout_ms: timeoutMs,
  });
  ctx.stopSpinner();

  const discovered = normalizeMeshDiscovered(res);
  const rejections = normalizeMeshRejections(res);
  // #1299: "discovery not running" must never read as an empty scan.
  const discoveryState = Array.isArray(res) ? undefined : res?.discovery_state;
  const meshEnabled = Array.isArray(res) ? undefined : res?.mesh_enabled;
  if (discoveryState === "disabled") {
    if (meshEnabled === false) {
      console.log(
        `\n${FG_YELLOW}Mesh is disabled (mesh.enabled=false in ~/.kervan/config.json) — discovery is not running.${RESET}`,
      );
      console.log(
        `${DIM}Set mesh.enabled=true in ~/.kervan/config.json and restart the daemon, then scan again.${RESET}`,
      );
    } else {
      console.log(
        `\n${FG_YELLOW}Mesh discovery is disabled (discovery_enabled=false or discovery_mode="disabled").${RESET}`,
      );
      console.log(
        `${DIM}Enable discovery in ~/.kervan/config.json and restart the daemon, then scan again.${RESET}`,
      );
    }
    logBeaconRejections(rejections, "Rejected Discovery Beacons");
    console.log();
    return;
  }
  if (discoveryState === "unavailable") {
    console.log(
      `\n${FG_YELLOW}Mesh discovery is unavailable in this daemon — the discovery service is not running.${RESET}`,
    );
    console.log(
      `${DIM}Check mesh.discovery_enabled / mesh.discovery_mode in ~/.kervan/config.json and restart the daemon.${RESET}`,
    );
    logBeaconRejections(rejections, "Rejected Discovery Beacons");
    console.log();
    return;
  }
  if (discovered.length === 0) {
    console.log(`\n${DIM}No active peers discovered on local subnet.${RESET}`);
    logBeaconRejections(rejections, "Rejected Discovery Beacons");
    console.log();
    return;
  }

  console.log(
    `\n${FG_GREEN}${BOLD}Discovered Mesh Candidates${RESET} ${DIM}(${discovered.length} found)${RESET}\n`,
  );
  for (const p of discovered) {
    const ep = formatDiscoveredEndpoints(p);
    const reach = formatReachabilityLabel(p, {
      reachable: `${FG_GREEN}[REACHABLE]${RESET}`,
      unreachable: `${FG_RED}[UNREACHABLE]${RESET}`,
      unchecked: `${DIM}[UNCHECKED]${RESET}`,
    });
    console.log(
      `  ${FG_CYAN}${BOLD}${sanitizeAlias(sanitizeTerminalText(p.alias))}${RESET} ${reach} @ ${ep} ${DIM}(${sanitizeDetail(sanitizeTerminalText(p.node_urn))})${RESET}`,
    );
    if (p.capabilities?.length) {
      const caps = p.capabilities
        .map((c) => sanitizeDetail(sanitizeTerminalText(c)))
        .join(", ");
      console.log(`    ${DIM}Caps:${RESET} ${caps}`);
    }
  }
  logBeaconRejections(rejections, "Rejected Discovery Beacons");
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
    let discovered: MeshDiscoveredPeer[] = [];
    try {
      const scanRes = await ctx.client.call("meshScan", {
        probe: false,
      });
      discovered = normalizeMeshDiscovered(scanRes);
    } catch {
      // ignore scan error on lookup
    }
    const match = findDiscoveredPeer(discovered, target);
    const candidateEp = match ? resolveDiscoveredEndpoint(match) : undefined;
    if (candidateEp) {
      endpoint = candidateEp;
    } else {
      ctx.stopSpinner();
      console.log(
        `\n${FG_RED}Cannot resolve '${target}' to an endpoint.${RESET}\n` +
          `${DIM}Peer was not found in mesh scan. Specify an endpoint directly (e.g. /mesh pair 192.0.2.50:7100).${RESET}\n`,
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
        `  ${BOLD}Peer:${RESET}     ${FG_CYAN}${sanitizeAlias(sanitizeTerminalText(res.peer.alias))}${RESET} (${res.peer.node_urn})\n` +
        `  ${BOLD}Tier:${RESET}     ${res.peer.trust_tier}\n` +
        `  ${BOLD}Node ID:${RESET}  ${res.peer.node_id}\n`,
    );
  } else if (res.status === "pending_consent" && res.candidate_peer) {
    // #1300: the daemon only returns pending_consent from the live-server
    // path, where the candidate was actually recorded at the Consent
    // Gate — so the approve/reject lines below are always actionable.
    console.log(
      `\n${FG_YELLOW}${BOLD}Mesh Pairing Quarantined at Consent Gate${RESET}\n` +
        `  ${BOLD}Candidate:${RESET} ${FG_CYAN}${sanitizeAlias(sanitizeTerminalText(res.candidate_peer.alias))}${RESET} (${res.candidate_peer.node_urn})\n` +
        `  ${BOLD}Node ID:${RESET}   ${res.candidate_peer.node_id}\n` +
        `  ${BOLD}SAS PIN:${RESET}   ${FG_ORANGE}${BOLD}${res.sas_code}${RESET}\n\n` +
        `  ${DIM}Approve with:${RESET} /mesh approve ${res.candidate_peer.node_id} [worker|director|admin]\n` +
        `  ${DIM}Reject with:${RESET}  /mesh reject ${res.candidate_peer.node_id}\n`,
    );
  } else {
    console.log(
      `\n${FG_GREEN}Pairing outcome: ${sanitizeDetail(sanitizeTerminalText(JSON.stringify(res)))}${RESET}\n`,
    );
  }
}

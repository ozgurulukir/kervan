/**
 * One source of truth for the `/mesh` subcommand set (#865).
 *
 * The dispatch (CLI and gateway), the slash-command registry and the one-shot
 * `kervan mesh --help` text all used to hand-maintain their own copy; they
 * drifted and `remove`/`set-tier`/`unblock --tier` were reachable only on the
 * Rust binary. `rpc` is the daemon method the subcommand calls, and the parity
 * test parses `router.rs` to fail when a mesh RPC has no surface here.
 */
export interface MeshCommandSpec {
  name: string;
  aliases?: string[];
  args: string;
  help: string;
  rpc: string;
}

export const MESH_COMMANDS: MeshCommandSpec[] = [
  {
    name: "status",
    args: "",
    help: "Show fleet mesh topology",
    rpc: "meshStatus",
  },
  {
    name: "peers",
    args: "",
    help: "List pinned and connected peers",
    rpc: "meshPeers",
  },
  {
    name: "scan",
    args: "[--no-probe] [--timeout <ms>]",
    help: "Scan the local network for peers",
    rpc: "meshScan",
  },
  {
    name: "pending",
    args: "",
    help: "List Consent Gate candidates",
    rpc: "meshPending",
  },
  {
    name: "pair",
    args: "<endpoint|alias>",
    help: "Initiate an outbound handshake",
    rpc: "meshPair",
  },
  {
    name: "approve",
    args: "<id> [--tier <tier>]",
    help: "Approve a quarantined node",
    rpc: "meshApproveConsent",
  },
  {
    name: "reject",
    args: "<id>",
    help: "Reject a quarantined node",
    rpc: "meshRejectConsent",
  },
  { name: "block", args: "<id>", help: "Block a peer", rpc: "meshBlock" },
  {
    name: "unblock",
    args: "<id> [--tier <tier>]",
    help: "Unblock a peer at an optional tier",
    rpc: "meshUnblock",
  },
  {
    name: "remove",
    aliases: ["unpair"],
    args: "<id>",
    help: "Unpin and remove a peer from the registry",
    rpc: "meshRemovePeer",
  },
  {
    name: "set-tier",
    args: "<id> <tier>",
    help: "Change a peer's trust tier",
    rpc: "meshSetTier",
  },
];

export const MESH_USAGE = `/mesh [${MESH_COMMANDS.map(
  (command) => command.name + (command.args ? ` ${command.args}` : ""),
).join("|")}]`;

export function findMeshCommand(name: string): MeshCommandSpec | undefined {
  const lowered = name.toLowerCase();
  return MESH_COMMANDS.find(
    (command) =>
      command.name === lowered || (command.aliases ?? []).includes(lowered),
  );
}

const VALUE_FLAGS = new Set(["--tier"]);

/** Positional arguments, skipping boolean flags and the values of value flags. */
export function meshPositionals(rest: string[]): string[] {
  const out: string[] = [];
  for (let index = 0; index < rest.length; index += 1) {
    const arg = rest[index];
    if (VALUE_FLAGS.has(arg)) {
      index += 1;
      continue;
    }
    if (arg.startsWith("--")) continue;
    out.push(arg);
  }
  return out;
}

/** Parse `--tier <value>` (and the legacy positional form) with a default. */
export function parseMeshTier(
  rest: string[],
  fallback = "worker",
  positionalIndex = 0,
): string {
  const index = rest.indexOf("--tier");
  if (index >= 0) {
    const value = rest[index + 1];
    if (value && !value.startsWith("--")) return value;
  }
  const positional = rest[positionalIndex];
  return positional && !positional.startsWith("--") ? positional : fallback;
}

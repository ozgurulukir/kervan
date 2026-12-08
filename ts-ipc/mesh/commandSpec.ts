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
    args: "<id> [--tier <tier>] [--projects <p1,p2|*>]",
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
  {
    name: "set-projects",
    args: "<id> <projects>",
    help: "Scope a peer's allowed projects (p1,p2, *, or none/--clear)",
    rpc: "meshSetProjects",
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

const VALUE_FLAGS = new Set(["--tier", "--projects"]);

/** Splits a comma-separated project list (`"none"` -> `[]` deny-all). */
export function parseProjectsList(raw: string): string[] {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.toLowerCase() === "none") return [];
  const out: string[] = [];
  for (const part of trimmed.split(",")) {
    const item = part.trim();
    if (item && !out.includes(item)) out.push(item);
  }
  return out;
}

/** Parse `--projects <val>` / `--projects=<val>` if supplied with a value. */
export function parseMeshProjectsFlag(rest: string[]): string[] | undefined {
  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === "--projects") {
      const val = rest[i + 1];
      return val && !val.startsWith("--") ? parseProjectsList(val) : undefined;
    }
    if (arg.startsWith("--projects=")) {
      return parseProjectsList(arg.slice("--projects=".length));
    }
  }
  return undefined;
}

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

/** Parse `--tier <value>` / `--tier=<value>` (and positional fallback via `meshPositionals`). */
export function parseMeshTier(
  rest: string[],
  fallback = "worker",
  positionalIndex = 0,
): string {
  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === "--tier") {
      const value = rest[i + 1];
      if (value && !value.startsWith("--")) return value;
    } else if (arg.startsWith("--tier=")) {
      const value = arg.slice("--tier=".length);
      if (value) return value;
    }
  }
  const positional = meshPositionals(rest)[positionalIndex];
  return positional || fallback;
}

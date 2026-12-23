import type { ChannelFormatter } from "../formatters/index.js";
import type { IpcTarget } from "../commandBridge.js";
import { isFlagLike } from "../../cli/flagParser.js";

/** Keyed-only receiver (#1005): params drift fails typecheck. */
export type TrustRpcClient = IpcTarget;

/**
 * /trust list | add <path> [--scope full|read-only] | revoke <path|sha256>
 *
 * Operator command over the workspace trust registry. Grants persist to
 * the GLOBAL config only; the `via` audit label records this surface
 * ("gateway") without affecting the decision. No prompt or inline
 * confirmation here on purpose: chat-surface trust grants are explicit
 * typed commands, not reflexive taps.
 */
export async function handleGatewayTrust(
  args: string,
  client: TrustRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const parts = args.trim().split(/\s+/).filter(Boolean);
  const sub = parts[0]?.toLowerCase();
  try {
    if (sub === "list" || !sub) {
      const res = await client.request("trust.list");
      const enabled = Boolean(res.enabled);
      const workspaces = Array.isArray(res.workspaces) ? res.workspaces : [];
      let out = `🛡 ${fmt.bold("Workspace Trust")}\n\n`;
      out += `• ${fmt.bold("Gate")}: ${
        enabled ? "enforced" : "shadow (enabled=false)"
      }\n`;
      if (workspaces.length === 0) {
        out += `\nNo trusted workspaces. Add one on the host:\n`;
        out += `${fmt.code("kervan trust add <path> [--scope full]")}\n`;
        return out;
      }
      out += "\n";
      for (const ws of workspaces) {
        const shaPrefix = String(ws.path_sha256 || "").slice(0, 12);
        out += `• ${fmt.code(ws.canonical_path)}\n`;
        out += `  scope=${fmt.code(ws.scope)} via=${fmt.code(ws.via)} sha256=${fmt.code(shaPrefix + "…")}\n`;
      }
      return out;
    }

    if (sub === "add") {
      // /trust add <path> [--scope full|read-only]
      const usage = `Usage: ${fmt.code("/trust add <path> [--scope full|read-only]")}`;
      const rest = parts.slice(1);
      let scope: "full" | "read-only" | undefined;
      const pathParts: string[] = [];
      let endOfFlags = false;
      for (let i = 0; i < rest.length; i++) {
        const token = rest[i];
        if (!endOfFlags) {
          if (token === "--") {
            endOfFlags = true;
            continue;
          }
          if (token === "--scope" || token.startsWith("--scope=")) {
            let value: string | undefined;
            if (token.startsWith("--scope=")) {
              value = token.slice("--scope=".length);
              if (!value) return usage;
            } else {
              value = rest[++i];
              // A dangling `--scope` must not silently fall back to the
              // default: an operator typing an incomplete command gets the
              // usage line, not an unintended (narrower) grant.
              if (!value || isFlagLike(value)) return usage;
            }
            if (value !== "full" && value !== "read-only") {
              return `Invalid scope ${fmt.code(value)}: use ${fmt.code("full")} or ${fmt.code("read-only")}`;
            }
            scope = value;
            continue;
          }
          if (isFlagLike(token)) {
            return `Unrecognized flag ${fmt.code(token)}\n${usage}`;
          }
        }
        pathParts.push(token);
      }
      const path = pathParts.join(" ");
      if (!path) {
        return usage;
      }
      const res = await client.request("trust.add", {
        path,
        ...(scope ? { scope } : {}),
        via: "gateway",
      });
      const entry = res?.entry;
      return [
        `✓ ${fmt.bold("Workspace trusted")}`,
        entry ? `  path: ${fmt.code(entry.canonical_path)}` : "",
        entry ? `  scope: ${fmt.code(entry.scope)}` : "",
        entry
          ? `  sha256: ${fmt.code(String(entry.path_sha256).slice(0, 12) + "…")}`
          : "",
        // The daemon flags a grant whose canonical path does not exist on
        // this host — surface it, a phantom entry can never match.
        res?.warning ? `  ⚠ ${res.warning}` : "",
        `  ${res?.hint || ""}`.trimEnd(),
      ]
        .filter(Boolean)
        .join("\n");
    }

    if (sub === "revoke") {
      const usage = `Usage: ${fmt.code("/trust revoke <path|sha256>")}`;
      const rest = parts.slice(1);
      const targetParts: string[] = [];
      let endOfFlags = false;
      for (const token of rest) {
        if (!endOfFlags) {
          if (token === "--") {
            endOfFlags = true;
            continue;
          }
          if (isFlagLike(token)) {
            return `Unrecognized flag ${fmt.code(token)}\n${usage}`;
          }
        }
        targetParts.push(token);
      }
      const target = targetParts.join(" ");
      if (!target) {
        return usage;
      }
      const res = await client.request("trust.revoke", {
        target,
      });
      if (!res?.removed) {
        return `No matching trusted workspace for ${fmt.code(target)}.`;
      }
      return `✓ Trust revoked for ${fmt.code(res.removed.canonical_path)}`;
    }

    return `Usage: ${fmt.code("/trust list | add <path> [--scope full|read-only] | revoke <path|sha256>")}`;
  } catch (err: any) {
    return formatError("Trust command failed", err?.message || String(err));
  }
}

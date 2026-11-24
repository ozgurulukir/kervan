import type { IpcClient } from "../../client.js";
import type {
  TrustListResult,
  TrustMutationResult,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";

export type TrustRpcClient = Pick<IpcClient, "request">;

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
      const res = await client.request<TrustListResult>("trust.list", {});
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
      const rest = parts.slice(1);
      const scopeFlagIdx = rest.findIndex(
        (t) =>
          t === "--scope" || t === "--scope=full" || t === "--scope=read-only",
      );
      let scope: "full" | "read-only" | undefined;
      let pathParts = rest;
      if (scopeFlagIdx >= 0) {
        const flag = rest[scopeFlagIdx];
        if (flag.includes("=")) {
          scope = flag.split("=")[1] as "full" | "read-only";
          pathParts = rest.filter((_, i) => i !== scopeFlagIdx);
        } else {
          const value = rest[scopeFlagIdx + 1];
          // A dangling `--scope` must not silently fall back to the
          // default: an operator typing an incomplete command gets the
          // usage line, not an unintended (narrower) grant.
          if (!value || value.startsWith("--")) {
            return `Usage: ${fmt.code("/trust add <path> [--scope full|read-only]")}`;
          }
          scope = value as "full" | "read-only";
          pathParts = rest.filter(
            (_, i) => i !== scopeFlagIdx && i !== scopeFlagIdx + 1,
          );
        }
        if (scope !== "full" && scope !== "read-only") {
          return `Invalid scope ${fmt.code(String(scope))}: use ${fmt.code("full")} or ${fmt.code("read-only")}`;
        }
      }
      const path = pathParts.join(" ");
      if (!path) {
        return `Usage: ${fmt.code("/trust add <path> [--scope full|read-only]")}`;
      }
      const res = await client.request<TrustMutationResult>("trust.add", {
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
      const target = parts.slice(1).join(" ");
      if (!target) {
        return `Usage: ${fmt.code("/trust revoke <path|sha256>")}`;
      }
      const res = await client.request<TrustMutationResult>("trust.revoke", {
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

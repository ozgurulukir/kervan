import type { UnifiedSearchParams } from "../../protocol/payloads.js";
import {
  sanitizeAlias,
  sanitizeDetail,
  sanitizeTerminalText,
} from "../../sanitize.js";
import type { IpcTarget } from "../commandBridge.js";
import type { ChannelFormatter } from "../formatters/index.js";

/** Keyed-only receiver (#998): params drift fails typecheck. */
export type FindRpcClient = IpcTarget;

export async function handleGatewayFind(
  args: string,
  client: FindRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const trimmed = args.trim();
  if (!trimmed) {
    return formatError(
      "Missing query",
      `Usage: ${fmt.code("/find <query> [--scope all|memory|deliverable|decision|incident] [--cross-project] [--limit N]")}`,
    );
  }

  let scope = "all";
  let meshScope: string | undefined = undefined;
  let crossProject = false;
  let limit = 5;

  const parts = trimmed.split(/\s+/);
  const queryParts: string[] = [];

  for (let i = 0; i < parts.length; i++) {
    const p = parts[i];
    if (p === "--scope" && i + 1 < parts.length) {
      scope = parts[++i];
    } else if (p.startsWith("--scope=")) {
      scope = p.slice("--scope=".length);
    } else if (p === "--mesh") {
      meshScope = "mesh";
    } else if (p.startsWith("--mesh=")) {
      meshScope = p.slice("--mesh=".length);
    } else if (p === "--cross-project" || p === "--fleet") {
      crossProject = true;
    } else if (p === "--limit" && i + 1 < parts.length) {
      const parsed = parseInt(parts[++i], 10);
      if (!isNaN(parsed)) limit = parsed;
    } else if (p.startsWith("--limit=")) {
      const parsed = parseInt(p.slice("--limit=".length), 10);
      if (!isNaN(parsed)) limit = parsed;
    } else {
      queryParts.push(p);
    }
  }

  const query = queryParts.join(" ").trim();
  if (!query) {
    return formatError("Missing query", `Usage: ${fmt.code("/find <query>")}`);
  }

  const params: UnifiedSearchParams = {
    query,
    scope,
    mesh_scope: meshScope,
    cross_project: crossProject,
    limit,
  };

  try {
    const res = await client.request("unifiedSearch", params);

    if (!res.results || res.results.length === 0) {
      return `No results found for "${query}" (scope: ${scope}).`;
    }

    if (res.summary) {
      return res.summary;
    }

    const lines = [`### Unified Search Results (${res.results.length} found)`];
    for (const hit of res.results) {
      const status = hit.freshness_badge
        ? ` ${sanitizeDetail(sanitizeTerminalText(hit.freshness_badge))}`
        : "";
      let localityBadge = "";
      const locality = hit.locality;
      if (locality && typeof locality === "object" && "Remote" in locality) {
        localityBadge = ` [Node: ${sanitizeAlias(sanitizeTerminalText(locality.Remote.node_alias))}]`;
      }
      // Peer-controlled hit text (mesh/memory records) can carry terminal
      // escapes and display-unsafe format chars; strip them at this render
      // boundary too (#1521 review) — same composition as the CLI path and
      // the gateway mesh consent render.
      const safeBadge = sanitizeDetail(sanitizeTerminalText(hit.badge));
      const safeTitle = sanitizeDetail(sanitizeTerminalText(hit.title));
      const safeProject = sanitizeDetail(sanitizeTerminalText(hit.project));
      const safeReference = sanitizeDetail(sanitizeTerminalText(hit.reference));
      const safeSnippet = sanitizeDetail(sanitizeTerminalText(hit.snippet));
      lines.push(
        `- **${safeBadge}** ${safeTitle}${localityBadge}${status} (Score: ${hit.score.toFixed(2)})\n  *Project*: \`${safeProject}\` | *Ref*: \`${safeReference}\`\n  > ${safeSnippet}`,
      );
    }
    return lines.join("\n");
  } catch (err: any) {
    return formatError("Search failed", err.message || String(err));
  }
}

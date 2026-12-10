import type { IpcTarget } from "../commandBridge.js";

export interface CatalogBridgeFormatter {
  bold(text: string): string;
  code(text: string): string;
  truncate(text: string, maxLen?: number): string;
}

/** Keyed-only receiver (#1005): params drift fails typecheck. */
export type CatalogRpcClient = IpcTarget;

export async function handleGatewayCatalog(
  args: string,
  client: CatalogRpcClient,
  formatter: CatalogBridgeFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const parts = args.trim().split(/\s+/).filter(Boolean);
  const subcmd = (parts[0] || "list").toLowerCase();

  if (subcmd === "sync") {
    return "🔄 To synchronize ecosystem catalog layers, run `kervan-team catalog sync` from the terminal.";
  }

  if (subcmd === "search" || subcmd === "query") {
    const queryStr = parts.slice(1).join(" ");
    if (!queryStr) {
      return "Usage: /catalog search <query>";
    }
    try {
      // Wire shape is { results, count } (scm_catalog_query) — the old
      // `entries` read made /catalog search always render empty.
      const res = await client.request("catalogQuery", {
        query: queryStr,
        limit: 25,
      });
      const list = res.results ?? [];
      if (list.length === 0) {
        return `📋 No catalog entries matched '${queryStr}'.`;
      }
      let out = `📋 ${formatter.bold("Kervan Catalog Search")} for '${queryStr}' (${list.length} items)\n\n`;
      for (const e of list) {
        out += `• [${e.category}] ${formatter.bold(e.name)} — ${formatter.code(e.relative_path || e.urn)}\n`;
      }
      return formatter.truncate(out.trimEnd());
    } catch (err: unknown) {
      return formatError(
        "Catalog search failed",
        err instanceof Error ? err.message : String(err),
      );
    }
  }

  if (subcmd === "decisions") {
    try {
      const result = await client.request("memoryList");
      const memories = Array.isArray(result?.memories) ? result.memories : [];
      const decisions = memories.filter(
        (m) => String(m?.category ?? "").toLowerCase() === "decision",
      );
      if (decisions.length === 0) {
        return "🧠 No architectural decisions in memory. Backfill with `kervan-team catalog extract-decisions <urn>`.";
      }
      let out = `🧠 ${formatter.bold("Architectural Decisions")} (${decisions.length})\n\n`;
      for (const d of decisions) {
        const importance =
          typeof d.importance === "number"
            ? ` ${formatter.code(d.importance.toFixed(2))}`
            : "";
        const content = String(d.content ?? "").replace(/\s+/g, " ");
        out += `• ${formatter.code(d.id)}${importance} ${formatter.truncate(content, 160)}\n`;
        if (d.source) {
          out += `  ↳ ${d.source}\n`;
        }
      }
      return formatter.truncate(out.trimEnd());
    } catch (err: unknown) {
      return formatError(
        "Decision listing failed",
        err instanceof Error ? err.message : String(err),
      );
    }
  }

  try {
    const category = parts[0] === "list" ? parts[1] : parts[0];
    const res = await client.request("catalogList", {
      category,
      limit: 25,
    });
    const list = res.entries ?? [];
    if (list.length === 0) {
      return "📋 No catalog entries found.";
    }
    let out = `📋 ${formatter.bold("Kervan Central Catalog")} (${list.length} items)\n\n`;
    for (const e of list) {
      out += `• [${e.category}] ${formatter.bold(e.name)} — ${formatter.code(e.relative_path || e.urn)}\n`;
    }
    return formatter.truncate(out.trimEnd());
  } catch (err: unknown) {
    return formatError(
      "Catalog list failed",
      err instanceof Error ? err.message : String(err),
    );
  }
}

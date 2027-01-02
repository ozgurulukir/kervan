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
import type { CliCommand, CliContext } from "../types.js";
import { MAX_FIND_LIMIT, parseFindLimit } from "../../gateway/commands/find.js";
import {
  sanitizeAlias,
  sanitizeDetail,
  sanitizeTerminalText,
} from "../../sanitize.js";

export const findCommand: CliCommand = {
  name: "/find",
  section: "Tools & Extensions",
  description:
    "Omni-discovery search across memory, decisions, incidents, and fleet deliverables",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const trimmed = args.trim();
    if (!trimmed) {
      console.log(
        `\n${FG_YELLOW}Usage: /find <query> [--scope all|memory|deliverable|decision|incident|mesh] [--mesh] [--cross-project] [--limit N]${RESET}\n`,
      );
      ctx.rl.prompt();
      return;
    }

    let scope = "all";
    let meshScope: string | undefined;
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
      } else if (p === "--limit" || p.startsWith("--limit=")) {
        const raw =
          p === "--limit" ? (parts[++i] ?? "") : p.slice("--limit=".length);
        const parsed = parseFindLimit(raw);
        if (parsed === null) {
          console.log(
            `\n${FG_RED}Invalid --limit: N must be a positive integer (1-${MAX_FIND_LIMIT}).${RESET}\n${FG_YELLOW}Usage: /find <query> [--scope all|memory|deliverable|decision|incident|mesh] [--mesh] [--cross-project] [--limit N]${RESET}\n`,
          );
          ctx.rl.prompt();
          return;
        }
        limit = parsed;
      } else {
        queryParts.push(p);
      }
    }

    const query = queryParts.join(" ").trim();
    if (!query) {
      console.log(`\n${FG_YELLOW}Please specify a search query.${RESET}\n`);
      ctx.rl.prompt();
      return;
    }

    ctx.startSpinner("Searching across cognitive memory and fleet catalog...");
    try {
      const res = (await ctx.client.call("unifiedSearch", {
        query,
        scope,
        mesh_scope: meshScope,
        cross_project: crossProject,
        limit,
      })) as {
        count: number;
        results: Array<{
          kind: string;
          badge: string;
          title: string;
          project: string;
          reference: string;
          score: number;
          snippet: string;
          freshness_badge?: string;
          locality?:
            | "Local"
            | {
                Remote: {
                  node_urn: string;
                  node_alias: string;
                  owner_pubkey_hex: string;
                };
              };
        }>;
        summary?: string;
      };

      ctx.stopSpinner();
      if (!res.results || res.results.length === 0) {
        console.log(
          `\n${DIM}No results found for "${query}" (scope: ${scope}).${RESET}\n`,
        );
      } else {
        console.log(
          `\n${FG_ORANGE}${BOLD}Unified Search Results${RESET} ${DIM}(${res.results.length} found, query: "${query}")${RESET}\n`,
        );

        for (const hit of res.results) {
          const badgeColor =
            hit.badge === "[DECISION]"
              ? FG_GREEN
              : hit.badge === "[INCIDENT]"
                ? FG_RED
                : hit.badge === "[DELIVERABLE]"
                  ? FG_CYAN
                  : FG_YELLOW;

          const freshPart = hit.freshness_badge
            ? ` ${sanitizeDetail(sanitizeTerminalText(hit.freshness_badge))}`
            : "";
          let localityBadge = "";
          if (
            hit.locality &&
            typeof hit.locality === "object" &&
            "Remote" in hit.locality
          ) {
            const remote = (
              hit.locality as {
                Remote: { node_alias: string; node_urn: string };
              }
            ).Remote;
            localityBadge = ` ${FG_ORANGE}[Node: ${sanitizeAlias(sanitizeTerminalText(remote.node_alias))}]${RESET}`;
          }

          const safeBadge = sanitizeDetail(sanitizeTerminalText(hit.badge));
          const safeTitle = sanitizeDetail(sanitizeTerminalText(hit.title));
          const safeProject = sanitizeDetail(sanitizeTerminalText(hit.project));
          const safeReference = sanitizeDetail(
            sanitizeTerminalText(hit.reference),
          );
          console.log(
            `  ${badgeColor}${BOLD}${safeBadge}${RESET} ${FG_WHITE}${BOLD}${safeTitle}${RESET}${localityBadge}${freshPart} ${DIM}(Score: ${hit.score.toFixed(2)})${RESET}`,
          );
          console.log(
            `  ${DIM}Project:${RESET} ${safeProject}  ${DIM}Ref:${RESET} ${FG_GRAY}${safeReference}${RESET}`,
          );
          if (hit.snippet) {
            console.log(
              `  ${DIM}> ${sanitizeDetail(sanitizeTerminalText(hit.snippet))}${RESET}`,
            );
          }
          console.log();
        }
      }
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}Search failed: ${err}${RESET}`);
    }

    ctx.rl.prompt();
  },
};

export const findCommands: CliCommand[] = [findCommand];

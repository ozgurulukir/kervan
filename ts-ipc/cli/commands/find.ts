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

export const findCommand: CliCommand = {
  name: "/find",
  section: "Tools & Extensions",
  description:
    "Omni-discovery search across memory, decisions, incidents, and fleet deliverables",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const trimmed = args.trim();
    if (!trimmed) {
      console.log(
        `\n${FG_YELLOW}Usage: /find <query> [--scope all|memory|deliverable|decision|incident] [--cross-project] [--limit N]${RESET}\n`,
      );
      ctx.rl.prompt();
      return;
    }

    let scope = "all";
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
      console.log(`\n${FG_YELLOW}Please specify a search query.${RESET}\n`);
      ctx.rl.prompt();
      return;
    }

    ctx.startSpinner("Searching across cognitive memory and fleet catalog...");
    try {
      const res = (await ctx.client.call("unifiedSearch", {
        query,
        scope,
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
            ? ` ${hit.freshness_badge}`
            : "";
          console.log(
            `  ${badgeColor}${BOLD}${hit.badge}${RESET} ${FG_WHITE}${BOLD}${hit.title}${RESET}${freshPart} ${DIM}(Score: ${hit.score.toFixed(2)})${RESET}`,
          );
          console.log(
            `  ${DIM}Project:${RESET} ${hit.project}  ${DIM}Ref:${RESET} ${FG_GRAY}${hit.reference}${RESET}`,
          );
          if (hit.snippet) {
            console.log(`  ${DIM}> ${hit.snippet}${RESET}`);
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

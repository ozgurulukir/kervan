import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GRAY,
  FG_GREEN,
  FG_MAGENTA,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import { handleMemoryProposals } from "./memoryProposals.js";
import type { CliCommand, CliContext } from "../types.js";

const CATEGORY_ALIASES: Record<string, string> = {
  fact: "fact",
  preference: "preference",
  pref: "preference",
  decision: "decision",
  dec: "decision",
  experience: "experience",
  exp: "experience",
};

function categoryColor(category?: string): string {
  if (category === "preference") return FG_MAGENTA;
  if (category === "decision") return FG_YELLOW;
  if (category === "experience") return FG_GREEN;
  return FG_CYAN;
}

export const memoryCommand: CliCommand = {
  name: "/memory",
  section: "Templates & Automation",
  description:
    "Memory system: /memory list|add|delete|clear|archive|restore|archives|cleanup|stats|reload|proposals|approve|reject",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const memArgs = args.trim();
    const subCmd = memArgs.split(/\s+/)[0] || "";
    const rest = memArgs.slice(subCmd.length).trim();

    if (await handleMemoryProposals(subCmd, rest, ctx)) {
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "list" || subCmd === "ls") {
      try {
        const result = await ctx.client.request("memoryList");
        const filter = rest.trim().toLowerCase();
        const target = CATEGORY_ALIASES[filter];
        if (filter && !target) {
          console.log(
            `\n${FG_YELLOW}Usage: /memory list [fact|preference|decision|experience]${RESET}\n`,
          );
        } else {
          const memories = target
            ? result.memories.filter(
                (m: { category?: string }) => m.category === target,
              )
            : result.memories;
          if (memories.length === 0) {
            console.log(`\n${DIM}No memories stored.${RESET}\n`);
          } else {
            console.log(
              `\n${FG_ORANGE}${BOLD}Long-term Memory${RESET} ${DIM}(${memories.length})${RESET}\n`,
            );
            for (const m of memories) {
              const catColor = categoryColor(m.category);
              const content =
                m.content.length > 80
                  ? m.content.slice(0, 80) + "…"
                  : m.content;
              console.log(
                `  ${catColor}${m.category.padEnd(10)}${RESET} ${FG_WHITE}${content}${RESET}  ${DIM}[${m.id}]${RESET}`,
              );
            }
            console.log();
          }
        }
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "add") {
      // /memory add [category] content
      const parts = rest.split(/\s+/);
      const category = CATEGORY_ALIASES[parts[0]] ?? "fact";
      const content = CATEGORY_ALIASES[parts[0]]
        ? parts.slice(1).join(" ")
        : rest;
      if (!content) {
        console.log(
          `\n${FG_YELLOW}Usage: /memory add [fact|preference|decision|experience] <content>${RESET}\n`,
        );
      } else {
        try {
          const result = await ctx.client.request("memoryAdd", {
            content,
            category,
          });
          console.log(
            `\n${FG_GREEN}✓ Memory added${RESET} ${DIM}[${result.memory.id}] ${result.memory.content}${RESET}\n`,
          );
        } catch (err) {
          console.error(`${FG_RED}${err}${RESET}`);
        }
      }
    } else if (subCmd === "delete" || subCmd === "del" || subCmd === "rm") {
      if (!rest) {
        console.log(`\n${FG_YELLOW}Usage: /memory delete <id>${RESET}\n`);
      } else {
        try {
          const result = await ctx.client.request("memoryDelete", {
            id: rest,
          });
          if (result.deleted) {
            console.log(`\n${FG_GREEN}✓ Memory deleted${RESET}\n`);
          } else {
            console.log(`\n${FG_YELLOW}Memory not found: ${rest}${RESET}\n`);
          }
        } catch (err) {
          console.error(`${FG_RED}${err}${RESET}`);
        }
      }
    } else if (subCmd === "clear") {
      try {
        const result = await ctx.client.request("memoryClear");
        console.log(
          `\n${FG_GREEN}✓ Cleared ${result.cleared} memories${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "stats") {
      try {
        const stats = await ctx.client.request("memoryStats");
        console.log(`\n${FG_ORANGE}${BOLD}Memory Statistics${RESET}\n`);
        for (const [k, v] of Object.entries(stats)) {
          console.log(
            `  ${FG_WHITE}${String(k).padEnd(24)}${RESET} ${FG_CYAN}${typeof v === "number" && !Number.isInteger(v) ? (v as number).toFixed(3) : v}${RESET}`,
          );
        }
        console.log();
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "reload") {
      try {
        const result = await ctx.client.request("memoryReload");
        console.log(
          `\n${FG_ORANGE}${BOLD}Memory Reload${RESET} ${result.success ? FG_GREEN : FG_RED}${result.success ? "✓" : "✗"}${RESET}\n`,
        );
        for (const s of result.stores) {
          const status = s.error
            ? `${FG_RED}${s.error}${RESET}`
            : s.degraded
              ? `${FG_YELLOW}degraded${RESET}`
              : `${FG_GREEN}ok${RESET}`;
          console.log(
            `  ${FG_WHITE}${s.path}${RESET} ${DIM}entries=${s.entries_loaded} degraded=${s.degraded}${RESET} ${status}`,
          );
        }
        console.log();
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "archive") {
      if (!rest) {
        console.log(`\n${FG_YELLOW}Usage: /memory archive <id>${RESET}\n`);
      } else {
        try {
          const result = await ctx.client.request("memoryArchive", {
            id: rest,
          });
          console.log(
            `\n${FG_GREEN}✓ Archived${RESET} ${DIM}[${result.archived.id}] ${result.archived.content}${RESET}\n`,
          );
        } catch (err) {
          console.error(`${FG_RED}${err}${RESET}`);
        }
      }
    } else if (subCmd === "restore") {
      if (!rest) {
        console.log(`\n${FG_YELLOW}Usage: /memory restore <id>${RESET}\n`);
      } else {
        try {
          const result = await ctx.client.request("memoryRestore", {
            id: rest,
          });
          console.log(
            `\n${FG_GREEN}✓ Restored${RESET} ${DIM}[${result.restored.id}] ${result.restored.content}${RESET}\n`,
          );
        } catch (err) {
          console.error(`${FG_RED}${err}${RESET}`);
        }
      }
    } else if (subCmd === "archives" || subCmd === "archived") {
      try {
        const result = await ctx.client.request("memoryArchiveList");
        if (!result.count) {
          console.log(`\n${DIM}No archived memories.${RESET}\n`);
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Archived Memories${RESET} ${DIM}(${result.count})${RESET}\n`,
          );
          for (const m of result.archived) {
            const content =
              m.content.length > 80 ? m.content.slice(0, 80) + "…" : m.content;
            console.log(
              `  ${FG_CYAN}${(m.category || "fact").padEnd(10)}${RESET} ${FG_WHITE}${content}${RESET}  ${DIM}[${m.id}] imp=${(m.importance ?? 0).toFixed?.(2) ?? m.importance}${RESET}`,
            );
          }
          console.log();
        }
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "cleanup") {
      try {
        const result = await ctx.client.request("memoryCleanup");
        console.log(
          `\n${FG_GREEN}✓ Cleanup complete${RESET} ${DIM}archived=${result.archived_count ?? 0} deleted=${result.deleted_count ?? 0} (${result.duration_ms ?? 0}ms)${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else {
      // P2-2: Static memory system description
      console.log(`\n${FG_ORANGE}${BOLD}📖 Kervan Memory System${RESET}`);
      console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
      console.log(
        `  ${FG_WHITE}[Working Memory]${RESET}${DIM}(Context Window)${RESET}`,
      );
      console.log(`  ${DIM}  Location: in-memory (daemon process)${RESET}`);
      console.log(
        `  ${DIM}  Compaction: auto-summarize past 85% threshold${RESET}`,
      );
      console.log(
        `  ${DIM}  Kept verbatim: last 4 messages, rest summarized${RESET}`,
      );
      console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
      console.log(
        `  ${FG_WHITE}[Long-term Memory]${RESET}${DIM}(Long-term Memory)${RESET}`,
      );
      console.log(`  ${DIM}  Location: ~/.kervan/memory.jsonl${RESET}`);
      console.log(`  ${DIM}  Format: JSONL (one memory per line)${RESET}`);
      console.log(
        `  ${DIM}  Categories: fact / preference / decision / experience${RESET}`,
      );
      console.log(
        `  ${DIM}  Decay: auto-archived after 90 days unused${RESET}`,
      );
      console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
      console.log(
        `  ${FG_WHITE}[Session Memory]${RESET}${DIM}(Session Memory)${RESET}`,
      );
      console.log(`  ${DIM}  Location: ~/.kervan/sessions/<id>.json${RESET}`);
      console.log(`  ${DIM}  Persisted: automatically after each turn${RESET}`);
      console.log(
        `  ${DIM}  Crash recovery: auto-loaded on daemon restart${RESET}`,
      );
      console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
      // Also try to call memory.list for current entries
      try {
        const memResult = await ctx.client.request("memoryList");
        if (memResult.count > 0) {
          console.log(
            `\n${FG_CYAN}memories${RESET} ${DIM}(${memResult.count})${RESET}`,
          );
          for (const m of memResult.memories) {
            const content =
              m.content.length > 60 ? m.content.slice(0, 60) + "…" : m.content;
            console.log(`  ${FG_WHITE}[${m.category}]${RESET} ${content}`);
          }
        } else {
          console.log(`\n${DIM}(no long-term memories yet)${RESET}`);
        }
      } catch {
        /* daemon may not support memoryList yet */
      }

      console.log(`\n  ${FG_ORANGE}${BOLD}Memory Commands${RESET}\n`);
      console.log(
        `  ${FG_WHITE}/memory list [category]${RESET}         ${DIM}List memories (optionally filter by category)${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory add [category] <text>${RESET}  ${DIM}Add a memory (fact/preference/decision/experience)${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory delete <id>${RESET}            ${DIM}Delete a memory${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory clear${RESET}                  ${DIM}Clear all memories${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory stats${RESET}                  ${DIM}Memory statistics${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory reload${RESET}                 ${DIM}Re-read memory from disk${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory archive <id>${RESET}           ${DIM}Archive a memory${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory restore <id>${RESET}           ${DIM}Restore an archived memory${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory archives${RESET}               ${DIM}List archived memories${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory cleanup${RESET}                ${DIM}Run decay & archive cleanup now${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory proposals [--json]${RESET}     ${DIM}List pending consolidation proposals${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory approve <id>${RESET}           ${DIM}Apply a consolidation proposal${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/memory reject <id>${RESET}            ${DIM}Reject a consolidation proposal${RESET}`,
      );
      console.log();
    }
    ctx.rl.prompt();
    return;
  },
};

export const memoryCommands: CliCommand[] = [memoryCommand];

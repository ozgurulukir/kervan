//! `/memory proposals|approve|reject` subcommands (#1369).
//! Proposals are operator-visible and applied only after explicit approval.

import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type { MemoryConsolidationProposal } from "../../protocol/payloads.js";
import type { CliContext } from "../types.js";

function printProposal(p: MemoryConsolidationProposal): void {
  const ids = p.entry_ids.join(", ");
  console.log(
    `  ${FG_CYAN}${p.proposal_id}${RESET} ${FG_YELLOW}${p.kind}${RESET} ${DIM}[${ids}]${RESET}`,
  );
  console.log(`    ${FG_WHITE}${p.rationale}${RESET}`);
  if (p.proposed_content) {
    const content =
      p.proposed_content.length > 100
        ? p.proposed_content.slice(0, 100) + "…"
        : p.proposed_content;
    console.log(`    ${DIM}proposed: ${content}${RESET}`);
  }
}

/** Returns true when `subCmd` belongs to the proposals approval surface. */
export async function handleMemoryProposals(
  subCmd: string,
  rest: string,
  ctx: CliContext,
): Promise<boolean> {
  if (subCmd === "proposals") {
    try {
      const result = await ctx.client.request("memoryProposals");
      if (rest.split(/\s+/).includes("--json")) {
        console.log(JSON.stringify(result, null, 2));
      } else if (result.count === 0) {
        console.log(`\n${DIM}No pending consolidation proposals.${RESET}\n`);
      } else {
        console.log(
          `\n${FG_ORANGE}${BOLD}Pending Memory Proposals${RESET} ${DIM}(${result.count})${RESET}\n`,
        );
        for (const p of result.proposals) printProposal(p);
        console.log();
      }
    } catch (err) {
      console.error(`${FG_RED}${err}${RESET}`);
    }
    return true;
  }
  if (subCmd === "approve" || subCmd === "reject") {
    const id = rest.trim().split(/\s+/)[0] || "";
    if (!id) {
      console.log(
        `\n${FG_YELLOW}Usage: /memory ${subCmd} <proposal-id>${RESET}\n`,
      );
      return true;
    }
    try {
      if (subCmd === "approve") {
        await ctx.client.request("memoryProposalsApprove", { id });
      } else {
        await ctx.client.request("memoryProposalsReject", { id });
      }
      console.log(
        `\n${FG_GREEN}✓ Proposal ${id} ${subCmd === "approve" ? "approved and applied" : "rejected"}${RESET}\n`,
      );
    } catch (err) {
      console.error(`${FG_RED}${err}${RESET}`);
    }
    return true;
  }
  return false;
}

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
import type { CliCommand, CliContext } from "../types.js";

/**
 * Runs the git status view and the extended subcommands (mirrors the old
 * exact-match-then-startsWith("/git ") chain).
 */
export const gitCommand: CliCommand = {
  name: "/git",
  section: "Projects & Git",
  description: "Git status; subcommands below",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    if (!args) {
      ctx.startSpinner("Getting git status...");
      try {
        const result = await ctx.client.request<{
          branch: string | null;
          has_changes: boolean;
          staged_files: string[];
          modified_files: string[];
          untracked_files: string[];
        }>("gitStatus");
        ctx.stopSpinner();
        console.log(`\n${FG_ORANGE}${BOLD}Git Status${RESET}\n`);
        if (result.branch) {
          console.log(`  ${FG_WHITE}Branch:${RESET} ${result.branch}`);
        }
        if (!result.has_changes) {
          console.log(`  ${DIM}No changes${RESET}`);
        } else {
          if (result.staged_files.length > 0) {
            console.log(`  ${FG_GREEN}Staged:${RESET}`);
            for (const f of result.staged_files) {
              console.log(`    ${FG_GREEN}+${RESET} ${f}`);
            }
          }
          if (result.modified_files.length > 0) {
            console.log(`  ${FG_YELLOW}Modified:${RESET}`);
            for (const f of result.modified_files) {
              console.log(`    ${FG_YELLOW}~${RESET} ${f}`);
            }
          }
          if (result.untracked_files.length > 0) {
            console.log(`  ${DIM}Untracked:${RESET}`);
            for (const f of result.untracked_files) {
              console.log(`    ${DIM}?${RESET} ${f}`);
            }
          }
        }
        console.log();
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }
    const gitArgs = args.trim();
    const parts = gitArgs.split(/\s+/);
    const subCmd = parts[0] || "";

    if (subCmd === "pr" && parts[1] === "list") {
      ctx.startSpinner("Fetching pull requests...");
      try {
        const result = await ctx.client.request<{
          pull_requests?: any[];
          error?: string;
        }>("gitPrList");
        ctx.stopSpinner();
        if (result.error) {
          console.log(`\n${FG_YELLOW}${result.error}${RESET}\n`);
        } else if (!result.pull_requests || result.pull_requests.length === 0) {
          console.log(`\n${DIM}No open pull requests.${RESET}\n`);
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Pull Requests${RESET} ${DIM}(${result.pull_requests.length})${RESET}\n`,
          );
          for (const pr of result.pull_requests) {
            console.log(
              `  ${FG_CYAN}#${pr.number}${RESET} ${FG_WHITE}${pr.title}${RESET}`,
            );
            console.log(
              `    ${DIM}${pr.state}${RESET}  ${pr.head_branch} → ${pr.base_branch}  ${DIM}by ${pr.author}${RESET}  ${pr.url}`,
            );
          }
          console.log();
        }
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "pr" && parts[1] === "create") {
      const title = parts.slice(2).join(" ");
      if (!title) {
        console.log(`\n${FG_YELLOW}Usage: /git pr create <title>${RESET}\n`);
        ctx.rl.prompt();
        return;
      }
      ctx.startSpinner("Creating PR...");
      try {
        const result = await ctx.client.request<{
          success: boolean;
          number?: number;
          url?: string;
          error?: string;
        }>("gitPrCreate", { title, body: "", base: "", head: "" });
        ctx.stopSpinner();
        if (result.success) {
          console.log(
            `\n${FG_GREEN}✓ PR #${result.number} created${RESET} ${DIM}${result.url}${RESET}\n`,
          );
        } else {
          console.log(`\n${FG_RED}${result.error}${RESET}\n`);
        }
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "branch") {
      ctx.startSpinner("Listing branches...");
      try {
        const result = await ctx.client.request<{
          branches?: any[];
          error?: string;
        }>("gitBranchList");
        ctx.stopSpinner();
        if (result.error) {
          console.log(`\n${FG_YELLOW}${result.error}${RESET}\n`);
        } else if (!result.branches || result.branches.length === 0) {
          console.log(`\n${DIM}No branches.${RESET}\n`);
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Branches${RESET} ${DIM}(${result.branches.length})${RESET}\n`,
          );
          for (const b of result.branches) {
            const marker = b.is_current ? `${FG_GREEN}*${RESET}` : " ";
            const ahead = b.ahead > 0 ? ` ${FG_GREEN}↑${b.ahead}${RESET}` : "";
            const behind = b.behind > 0 ? ` ${FG_RED}↓${b.behind}${RESET}` : "";
            console.log(
              `  ${marker} ${FG_WHITE}${b.name}${RESET}${ahead}${behind}  ${DIM}${b.last_commit} ${b.last_commit_msg}${RESET}`,
            );
          }
          console.log();
        }
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "conflict") {
      ctx.startSpinner("Checking conflicts...");
      try {
        const result = await ctx.client.request<{
          conflicts?: any[];
          has_conflicts?: boolean;
          error?: string;
        }>("gitConflictCheck");
        ctx.stopSpinner();
        if (result.error) {
          console.log(`\n${FG_YELLOW}${result.error}${RESET}\n`);
        } else if (!result.has_conflicts) {
          console.log(`\n${FG_GREEN}✓ No conflicts detected${RESET}\n`);
        } else {
          console.log(
            `\n${FG_RED}${BOLD}Conflicts detected${RESET} ${DIM}(${(result.conflicts || []).length})${RESET}\n`,
          );
          for (const c of result.conflicts || []) {
            console.log(
              `  ${FG_YELLOW}⚠${RESET} ${FG_WHITE}${c.file}${RESET} ${c.resolved ? FG_GREEN + "resolved" : FG_RED + "unresolved"}${RESET}`,
            );
          }
          console.log();
        }
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    console.log(`\n${FG_ORANGE}${BOLD}Git Commands${RESET}\n`);
    console.log(
      `  ${FG_WHITE}/git${RESET}               ${DIM}Git status (branch, changes)${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/git pr list${RESET}       ${DIM}List pull requests${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/git pr create <title>${RESET} ${DIM}Create a pull request${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/git branch${RESET}         ${DIM}List branches${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/git conflict${RESET}       ${DIM}Check for merge conflicts${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/diff${RESET}              ${DIM}Git diff summary${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/commit <msg>${RESET}      ${DIM}Stage all and commit${RESET}\n`,
    );
    ctx.rl.prompt();
    return;
  },
};

export const diffCommand: CliCommand = {
  name: "/diff",
  section: "Projects & Git",
  description: "Git diff summary",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    ctx.startSpinner("Running git diff...");
    try {
      const result = await ctx.client.call("gitDiff");
      ctx.stopSpinner();
      console.log(`\n${FG_ORANGE}${BOLD}Git Diff${RESET}\n`);
      console.log(result.diff);
      console.log();
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
  },
};

export const commitCommand: CliCommand = {
  name: "/commit",
  section: "Projects & Git",
  description: "Stage all and commit: /commit <message>",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const message = args.trim();
    if (!message) {
      console.log(`\n${FG_YELLOW}Usage: /commit <message>${RESET}\n`);
      ctx.rl.prompt();
      return;
    }
    ctx.startSpinner("Committing...");
    try {
      const result = await ctx.client.call("gitCommit", { message });
      ctx.stopSpinner();
      console.log(
        `\n${FG_GREEN}${BOLD}Committed${RESET} ${DIM}${result.hash}${RESET} ${result.message}\n`,
      );
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
  },
};

export const gitCommands: CliCommand[] = [
  gitCommand,
  diffCommand,
  commitCommand,
];

/**
 * Intentionally exceeds the 300-line guideline: the /permission quick panel
 * and /permissions full manager share the permissions RPC surface and
 * status-mode vocabulary — splitting them would duplicate that contract.
 */
import {
  BOLD,
  DIM,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type { CliCommand, CliContext } from "../types.js";

export const permissionCommand: CliCommand = {
  name: "/permission",
  section: "Telemetry & Permissions",
  description: "Permission gate grants: /permission status|grant|revoke",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const permArgs = args.trim();
    const parts = permArgs.split(/\s+/);
    const subCmd = parts[0] || "";

    if (subCmd === "status" || subCmd === "") {
      try {
        const result = await ctx.client.request<{
          rules: any[];
          count: number;
        }>("permissionStatus");
        console.log(
          `\n${FG_ORANGE}${BOLD}Permission Rules${RESET} ${DIM}(${result.count})${RESET}\n`,
        );
        for (const r of result.rules) {
          const deny = r.auto_deny ? ` ${FG_RED}[deny]${RESET}` : "";
          const confirm = r.require_confirmation
            ? ` ${FG_YELLOW}[confirm]${RESET}`
            : "";
          const allow =
            !r.auto_deny && !r.require_confirmation
              ? ` ${FG_GREEN}[allow]${RESET}`
              : "";
          console.log(
            `  ${FG_WHITE}${r.tool}${RESET} ${DIM}${r.action}${RESET} ${DIM}→${RESET} ${r.target_pattern || "*"}${deny}${confirm}${allow}`,
          );
          console.log(`    ${DIM}${r.description}${RESET}`);
        }
        console.log();
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "grant") {
      const tool = parts[1];
      const action = parts[2];
      const target = parts[3];
      if (!tool || !action || !target) {
        console.log(
          `\n${FG_YELLOW}Usage: /permission grant <tool> <action> <target> [--permanent]${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      const permanent = parts.includes("--permanent");
      try {
        await ctx.client.request("permissionGrant", {
          tool,
          action,
          target,
          permanent,
        });
        console.log(
          `\n${FG_GREEN}✓ Granted:${RESET} ${FG_WHITE}${tool} ${action} ${target}${RESET} ${DIM}${permanent ? "(permanent)" : "(session)"}${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "revoke") {
      const tool = parts[1];
      const action = parts[2];
      const target = parts[3];
      if (!tool || !action || !target) {
        console.log(
          `\n${FG_YELLOW}Usage: /permission revoke <tool> <action> <target>${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<{
          success: boolean;
          removed: number;
        }>("permissionRevoke", { tool, action, target });
        if (result.success) {
          console.log(
            `\n${FG_GREEN}✓ Revoked ${result.removed} grant(s)${RESET}\n`,
          );
        } else {
          console.log(`\n${FG_YELLOW}No matching grants found${RESET}\n`);
        }
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    console.log(`\n${FG_ORANGE}${BOLD}Permission Commands${RESET}\n`);
    console.log(
      `  ${FG_WHITE}/permission status${RESET}                        ${DIM}Show all permission rules${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/permission grant <tool> <action> <target>${RESET}  ${DIM}Grant permission${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/permission revoke <tool> <action> <target>${RESET} ${DIM}Revoke permission${RESET}\n`,
    );
    ctx.rl.prompt();
    return;
  },
};

export const permissionsCommand: CliCommand = {
  name: "/permissions",
  section: "Telemetry & Permissions",
  description:
    "Permission rules & mode: /permissions [allow|deny|ask|mode|timeout|persist|remove]",
  execute: async (rawArgs: string, ctx: CliContext): Promise<void> => {
    const args = rawArgs.trim();

    // /permissions (no args) — show the current permission overview
    if (!args) {
      try {
        const info = await ctx.client.request<any>("permissions.info", {});
        console.log(
          `\n${FG_ORANGE}${BOLD}🔒 Permission Rules${RESET} ${DIM}(mode: ${info.mode ?? "default"})${RESET}\n`,
        );

        console.log(
          `  ${DIM}ask timeout: ${info.ask_timeout_secs ?? 300}s • persist grants: ${(info.persist_grants ?? true) ? "on" : "off"}\n`,
        );

        // The daemon serializes rule maps as objects keyed by source
        // ({user: [...]}) — flatten before rendering.
        const renderRules = (
          rules: any,
          symbol: string,
          color: string,
          label: string,
          hint: string,
        ) => {
          const entries = Object.entries(rules ?? {}) as Array<[string, any[]]>;
          const total = entries.reduce(
            (n, [, rs]) => n + (rs as any[]).length,
            0,
          );
          console.log(
            `  ${color}${BOLD}${symbol} ${label} (${total})${RESET} ${DIM}— ${hint}${RESET}`,
          );
          for (const [source, rs] of entries) {
            for (const r of rs ?? []) {
              const t = r.tool_name ?? "?";
              const p = r.rule_content ? ` "${r.rule_content}"` : "";
              console.log(
                `    ${color}${symbol}${RESET} ${t}${p} ${DIM}(${source})${RESET}`,
              );
            }
          }
        };

        renderRules(
          info.always_allow_rules,
          "✓",
          FG_GREEN,
          "Allow",
          "auto-approve",
        );
        console.log("");
        renderRules(
          info.always_deny_rules,
          "✗",
          FG_RED,
          "Deny",
          "always reject",
        );
        console.log("");
        renderRules(
          info.always_ask_rules,
          "?",
          FG_YELLOW,
          "Ask",
          "prompt user",
        );

        console.log(`\n  ${DIM}Usage:${RESET}`);
        console.log(
          `  ${FG_WHITE}/permissions allow <tool> [glob]${RESET}  ${DIM}Add allow rule${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}/permissions deny <tool> [glob]${RESET}   ${DIM}Add deny rule${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}/permissions ask <tool> [glob]${RESET}    ${DIM}Add ask rule${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}/permissions mode <m>${RESET}             ${DIM}Set mode (default|plan|bypass|auto)${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}/permissions timeout <s>${RESET}          ${DIM}Prompt timeout 5-3600s${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}/permissions persist <on|off>${RESET}     ${DIM}Persist allow-always grants${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}/permissions remove <cat> <tool> [glob]${RESET} ${DIM}Remove rule${RESET}\n`,
        );
      } catch (err) {
        console.error(`\n${FG_RED}Failed to get permissions: ${err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    const parts = args.split(/\s+/);
    const sub = parts[0];

    // /permissions mode <mode>
    if (sub === "mode" && parts[1]) {
      const mode = parts[1];
      try {
        await ctx.client.request("permissions.setMode", { mode });
        console.log(
          `\n${FG_GREEN}${BOLD}✓ Permission mode set to: ${mode}${RESET}\n`,
        );
      } catch (err) {
        console.error(`\n${FG_RED}Failed to set mode: ${err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    // /permissions timeout <seconds>
    if (sub === "timeout") {
      const seconds = Number(parts[1]);
      if (!parts[1] || !Number.isInteger(seconds) || seconds <= 0) {
        console.log(
          `\n${FG_YELLOW}Usage: /permissions timeout <seconds>${RESET} ${DIM}(5-3600)${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      try {
        await ctx.client.request("permissions.setAskTimeout", { seconds });
        console.log(
          `\n${FG_GREEN}${BOLD}✓ Ask timeout set to ${seconds}s${RESET}\n`,
        );
      } catch (err) {
        console.error(`\n${FG_RED}Failed to set timeout: ${err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    // /permissions persist <on|off>
    if (sub === "persist") {
      const value = parts[1]?.toLowerCase();
      if (value !== "on" && value !== "off") {
        console.log(
          `\n${FG_YELLOW}Usage: /permissions persist <on|off>${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      const enabled = value === "on";
      try {
        await ctx.client.request("permissions.setPersistGrants", { enabled });
        console.log(
          `\n${FG_GREEN}${BOLD}✓ Allow-always persistence ${enabled ? "enabled" : "disabled"}${RESET}\n`,
        );
      } catch (err) {
        console.error(`\n${FG_RED}Failed to set persistence: ${err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    // /permissions allow|deny|ask <tool> [glob]
    if (sub === "allow" || sub === "deny" || sub === "ask") {
      if (!parts[1]) {
        console.log(
          `\n${FG_YELLOW}Usage: /permissions ${sub} <tool> [glob]${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      const toolName = parts[1];
      const ruleContent = parts[2] || null;
      try {
        await ctx.client.request("permissions.addRule", {
          category: sub,
          tool_name: toolName,
          rule_content: ruleContent,
        });
        const glob = ruleContent ? ` "${ruleContent}"` : "";
        console.log(
          `\n${FG_GREEN}${BOLD}✓ Added ${sub} rule: ${toolName}${glob}${RESET}\n`,
        );
      } catch (err) {
        console.error(`\n${FG_RED}Failed to add rule: ${err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    // /permissions remove <category> <tool> [glob]
    if (sub === "remove" || sub === "rm") {
      if (!parts[1] || !parts[2]) {
        console.log(
          `\n${FG_YELLOW}Usage: /permissions remove <allow|deny|ask> <tool> [glob]${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      const category = parts[1];
      const toolName = parts[2];
      const ruleContent = parts[3] || null;
      try {
        await ctx.client.request("permissions.removeRule", {
          category,
          tool_name: toolName,
          rule_content: ruleContent,
        });
        const glob = ruleContent ? ` "${ruleContent}"` : "";
        console.log(
          `\n${FG_GREEN}${BOLD}✓ Removed ${category} rule: ${toolName}${glob}${RESET}\n`,
        );
      } catch (err) {
        console.error(`\n${FG_RED}Failed to remove rule: ${err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    // Unknown subcommand
    console.log(`\n${FG_YELLOW}Unknown subcommand: ${sub}${RESET}`);
    console.log(
      `  ${DIM}Try: /permissions, /permissions allow <tool> [glob]${RESET}\n`,
    );
    ctx.rl.prompt();
    return;
  },
};

export const permissionCommands: CliCommand[] = [
  permissionCommand,
  permissionsCommand,
];

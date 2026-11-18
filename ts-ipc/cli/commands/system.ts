import * as fs from "node:fs";
import * as path from "node:path";
import {
  BOLD,
  DIM,
  ESC,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import { formatToolHealth, type ToolHealthData } from "../../toolHealth.js";
import { isSecretKey, maskSecretValues } from "../../mask.js";
import { getSocketDir } from "../../platform.js";
import {
  getCliLogLevel,
  setCliLogLevel,
  type CliLogLevel,
} from "../../logger.js";
import type { CliCommand, CliContext } from "../types.js";

export const quitCommand: CliCommand = {
  name: "/quit",
  aliases: ["/exit", "/q"],
  section: "Session & Info",
  description: "Disconnect (daemon keeps running; aliases: /exit, /q)",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    console.log(`\n${DIM}Disconnecting (daemon stays running)...${RESET}`);
    await ctx.control.close().catch(() => {});
    await ctx.client.disconnect();
    process.exit(0);
  },
};

export const shutdownCommand: CliCommand = {
  name: "/shutdown",
  section: "Session & Info",
  description: "Stop the daemon process",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    console.log(`\n${DIM}Shutting down daemon...${RESET}`);
    let daemonPid: number | null = null;
    try {
      // Resolve via the platform seam so KERVAN_SOCKET_DIR overrides (Windows
      // service layout, isolated runs) are honored — matching the daemon's
      // metadata location instead of assuming the tmpdir default.
      const socketDir = getSocketDir();
      const files = await fs.promises.readdir(socketDir);
      const jsonFiles = files.filter((f) => f.endsWith(".json"));

      const results = await Promise.all(
        jsonFiles.map(async (file) => {
          try {
            const content = await fs.promises.readFile(
              path.join(socketDir, file),
              "utf-8",
            );
            return JSON.parse(content);
          } catch {
            return null;
          }
        }),
      );

      for (const meta of results) {
        if (meta && meta.socket === ctx.socketPath) {
          daemonPid = meta.pid;
          break;
        }
      }
    } catch {}
    try {
      await ctx.client.call("shutdown");
    } catch {}
    await ctx.control.close().catch(() => {});
    await ctx.client.disconnect();
    if (daemonPid) {
      const deadline = Date.now() + 3000;
      while (Date.now() < deadline) {
        try {
          process.kill(daemonPid, 0);
        } catch {
          break;
        }
        await new Promise((r) => setTimeout(r, 200));
      }
      try {
        process.kill(daemonPid, 0);
        process.kill(daemonPid, "SIGKILL");
      } catch {}
    }
    process.exit(0);
  },
};

export const clearCommand: CliCommand = {
  name: "/clear",
  section: "Session & Info",
  description: "Clear screen",
  execute: (_args: string, ctx: CliContext): void => {
    process.stdout.write(`${ESC}2J${ESC}H`);
    ctx.rl.prompt();
  },
};

export const verboseCommand: CliCommand = {
  name: "/verbose",
  section: "Session & Info",
  description: "Verbose output controls: /verbose [on|off|status]",
  execute: (args: string, ctx: CliContext): void => {
    const arg = args.trim().toLowerCase();
    const levels: CliLogLevel[] = ["quiet", "normal", "verbose"];
    if (arg === "" || arg === "status") {
      console.log(`${DIM}Log level: ${getCliLogLevel()}${RESET}`);
      console.log(`${DIM}Usage: /verbose <on|off|status>${RESET}`);
    } else if (arg === "on") {
      setCliLogLevel("verbose");
      console.log(`${FG_GREEN}✓ Log level: verbose${RESET}`);
    } else if (arg === "off") {
      setCliLogLevel("quiet");
      console.log(`${FG_GREEN}✓ Log level: quiet${RESET}`);
    } else if (levels.includes(arg as CliLogLevel)) {
      setCliLogLevel(arg as CliLogLevel);
      console.log(`${FG_GREEN}✓ Log level: ${arg}${RESET}`);
    } else {
      console.log(`${FG_RED}Unknown level: ${arg}${RESET}`);
      console.log(`${DIM}Usage: /verbose <on|off|status>${RESET}`);
    }
    ctx.rl.prompt();
  },
};

export const healthCommand: CliCommand = {
  name: "/health",
  section: "Session & Info",
  description: "Tool health overview: /health [all]",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    try {
      const data = await ctx.client.request<ToolHealthData>("toolHealth", {});
      console.log(
        `\n${FG_ORANGE}${BOLD}🏥 Tool Health${RESET}\n${formatToolHealth(data, {
          verbose: args.trim() === "all",
        })}\n`,
      );
    } catch (err) {
      console.error(`${FG_RED}Failed to get tool health: ${err}${RESET}\n`);
    }
    ctx.rl.prompt();
  },
};

export const configCommand: CliCommand = {
  name: "/config",
  section: "Session & Info",
  description:
    "View or mutate configuration: /config [reload | set <key> <value> [--confirm]]",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const trimmed = args.trim();
    if (trimmed === "reload") {
      try {
        const res = await ctx.client.request<any>("config.reload", {});
        console.log(
          `\n${FG_GREEN}✓ Configuration reloaded successfully${RESET}`,
        );
        if (
          Array.isArray(res.non_reloadable_ignored) &&
          res.non_reloadable_ignored.length > 0
        ) {
          for (const item of res.non_reloadable_ignored) {
            console.log(
              `  ${FG_ORANGE}⚠ Ignored (requires daemon restart):${RESET} ${DIM}${item}${RESET}`,
            );
          }
        }
        console.log();
      } catch (err: any) {
        console.error(
          `\n${FG_RED}Failed to reload config: ${err.message || err}${RESET}\n`,
        );
      }
      ctx.rl.prompt();
      return;
    }

    if (trimmed.startsWith("set")) {
      const rest = trimmed.slice(3).trim();
      const tokens = rest.split(/\s+/);
      const confirmIndex = tokens.findIndex(
        (t) => t === "--confirm" || t === "-y",
      );
      const confirm = confirmIndex !== -1;
      if (confirm) {
        tokens.splice(confirmIndex, 1);
      }
      if (tokens.length < 2) {
        console.log(
          `\n${FG_YELLOW}Usage: /config set <key> <value> [--confirm]${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      const key = tokens[0];
      const rawVal = tokens.slice(1).join(" ");
      let parsedVal: unknown;
      try {
        parsedVal = JSON.parse(rawVal);
      } catch {
        parsedVal = rawVal;
      }
      try {
        const res = await ctx.client.request<any>("config.set", {
          key,
          value: parsedVal,
          confirm,
        });
        // The set response must never echo the raw value into scrollback,
        // session recorders or transcripts (#465): a secret-named key prints
        // only the mask (no reveal); any other value still passes the shared
        // mask so a credential-shaped string is not printed either.
        const displayValue = isSecretKey(key)
          ? "[REDACTED]"
          : maskSecretValues(res.value);
        console.log(
          `\n${FG_GREEN}✓ Configuration updated:${RESET} ${key} = ${JSON.stringify(displayValue)}\n`,
        );
      } catch (err: any) {
        console.error(
          `\n${FG_RED}Failed to set config: ${err.message || err}${RESET}\n`,
        );
      }
      ctx.rl.prompt();
      return;
    }

    try {
      const result = await ctx.client.request<any>("config.show", {});
      const masked = maskSecretValues(result);
      console.log(
        `\n${FG_ORANGE}${BOLD}⚙ Configuration${RESET} ${DIM}(keys masked)${RESET}\n`,
      );
      console.log(JSON.stringify(masked, null, 2));
      console.log();
    } catch (err) {
      console.error(`${FG_RED}Failed to get config: ${err}${RESET}\n`);
    }
    ctx.rl.prompt();
  },
};

export const systemCommands: CliCommand[] = [
  quitCommand,
  shutdownCommand,
  clearCommand,
  verboseCommand,
  healthCommand,
  configCommand,
];

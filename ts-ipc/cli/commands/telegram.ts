import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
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
import { kervanHomeOpt } from "../../config.js";
import type { CliCommand, CliContext } from "../types.js";
import { verifyCoreBinary } from "../../coreBinary.js";
import {
  scriptDirFromModuleUrl,
  selectTelegramGatewayScript,
} from "./telegramGatewayScript.js";
import { telegramGatewayCmdlineVerified } from "./telegramStopTarget.js";

export const telegramCommands: CliCommand[] = [
  {
    name: "/telegram",
    section: "Input & Integrations",
    description: "Manage Telegram gateway: /telegram start|stop|status",
    execute: async (args: string, ctx: CliContext): Promise<void> => {
      const telegramArgs = args.trim();
      const subCmd = telegramArgs.split(/\s+/)[0] || "";
      // Shared helper (#181): the trimmed KERVAN_HOME resolution every
      // surface uses, so the CLI never forks a second root from a
      // whitespace-padded env value. With no state root there is no home to
      // run the gateway in — refuse instead of falling back to the cwd (#669).
      const homeDir = kervanHomeOpt();
      if (!homeDir) {
        console.error(
          `\n${FG_RED}No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so the Telegram gateway has nowhere to keep its pid/log/feed files.${RESET}\n`,
        );
        ctx.printPrompt();
        return;
      }
      // Pid/log live in the resolved state root (#669), the same place the
      // gateway records them; a hardcoded `os.homedir()/.kervan` join would
      // split `start`/`stop` from a relocated `KERVAN_HOME`.
      const tgPidFile = path.join(homeDir, "telegram-gateway.pid");
      const tgLogFile = path.join(homeDir, "telegram-gateway.log");
      // The helper keeps cwd checkouts out of the default candidate list
      // (#1192); the chosen script is verified before spawn below.
      const scriptDir = scriptDirFromModuleUrl(import.meta.url);
      const gatewayScript = selectTelegramGatewayScript({ homeDir, scriptDir });

      if (subCmd === "start") {
        // Check if already running
        if (fs.existsSync(tgPidFile)) {
          try {
            const pidData = JSON.parse(fs.readFileSync(tgPidFile, "utf-8"));
            try {
              process.kill(pidData.pid, 0);
              // Identity check (#1523): raw liveness is not enough — a
              // recycled pid must not block startup forever ("already
              // running"). Verify the exact gateway argv like `stop` does;
              // on mismatch, drop the stale pid file and fall through.
              if (telegramGatewayCmdlineVerified(pidData.pid)) {
                console.log(
                  `\n${FG_YELLOW}Telegram gateway already running (pid=${pidData.pid}, @${pidData.bot_username || "?"}).${RESET}\n`,
                );
                ctx.printPrompt();
                return;
              }
              console.log(
                `\n${FG_YELLOW}Stale PID file: pid=${pidData.pid} is not the Telegram gateway (recycled PID). Cleaning up.${RESET}\n`,
              );
              try {
                fs.unlinkSync(tgPidFile);
              } catch {}
            } catch {
              /* dead process, continue */
            }
          } catch {
            /* invalid pid file, continue */
          }
        }

        try {
          verifyCoreBinary(gatewayScript);
        } catch (err) {
          console.error(
            `\n${FG_RED}Refusing to start Telegram gateway: ${err}${RESET}\n`,
          );
          ctx.printPrompt();
          return;
        }

        // Find tsx: hoisted workspace root first, then relative repo root,
        // then legacy layout. The gateway is spawned as
        // `node <tsx-entry> <script>`, so the entry must be JavaScript: on
        // Windows `node_modules/.bin/tsx` is a `/bin/sh` shim that node
        // cannot parse — spawn the package's real `dist/cli.mjs` there
        // instead (the self-contained destination install, #930).
        const tsxEntry =
          process.platform === "win32"
            ? path.join("tsx", "dist", "cli.mjs")
            : path.join(".bin", "tsx");
        const tsxCandidates = [
          path.join(homeDir, "node_modules", tsxEntry),
          path.resolve(scriptDir, "..", "..", "..", "node_modules", tsxEntry),
          path.join(homeDir, "gateways", "telegram", "node_modules", tsxEntry),
          path.join(homeDir, "kervan-telegram", "node_modules", tsxEntry),
        ];
        const tsxPath =
          tsxCandidates.find((p) => fs.existsSync(p)) ||
          path.join(path.dirname(process.execPath), "tsx");

        // Spawn gateway as detached background process. The log open and
        // spawn setup stay inside the try (#1525): a state root that does
        // not exist or is not writable must print an error and re-prompt,
        // not escape `execute` as an unhandled rejection that kills the
        // REPL (registry/cli.ts/pasteInput never catch it).
        let logFd: number | undefined;
        try {
          logFd = fs.openSync(tgLogFile, "a");
          const child = spawn(process.execPath, [tsxPath, gatewayScript], {
            cwd: homeDir,
            stdio: ["ignore", logFd, logFd],
            env: { ...process.env, KERVAN_TELEGRAM_CWD: process.cwd() },
            detached: true,
          });
          child.on("error", (err) => {
            console.error(
              `${FG_RED}Failed to spawn gateway: ${err.message}${RESET}`,
            );
          });
          child.unref();
          console.log(
            `\n${FG_GREEN}${BOLD}Telegram gateway starting...${RESET}`,
          );
          console.log(`${DIM}  Log: ${tgLogFile}${RESET}`);
          console.log(`${DIM}  PID file: ${tgPidFile}${RESET}\n`);
        } catch (err) {
          console.error(
            `\n${FG_RED}Failed to start Telegram gateway: ${err}${RESET}\n`,
          );
          ctx.printPrompt();
          return;
        } finally {
          if (logFd !== undefined) {
            try {
              fs.closeSync(logFd);
            } catch {}
          }
        }
      } else if (subCmd === "stop") {
        if (!fs.existsSync(tgPidFile)) {
          console.log(
            `\n${FG_YELLOW}Telegram gateway is not running (no PID file).${RESET}\n`,
          );
        } else {
          try {
            const pidData = JSON.parse(fs.readFileSync(tgPidFile, "utf-8"));
            const pid = pidData.pid;
            let isRunning = false;
            try {
              process.kill(pid, 0);
              isRunning = true;
            } catch {
              isRunning = false;
            }

            if (!isRunning) {
              console.log(
                `\n${FG_YELLOW}Process ${pid} not running. Cleaning up stale PID file.${RESET}\n`,
              );
              try {
                fs.unlinkSync(tgPidFile);
              } catch {}
            } else {
              // Verify process identity by exact argv (#1522): a substring
              // cmdline check would SIGTERM a recycled pid whose argv merely
              // contains "gateway". Off Linux the helper defers (true).
              const verified = telegramGatewayCmdlineVerified(pid);

              if (!verified) {
                console.log(
                  `\n${FG_YELLOW}Process ${pid} does not appear to be the Telegram gateway (recycled PID). Refusing to signal. Cleaning up PID file.${RESET}\n`,
                );
                try {
                  fs.unlinkSync(tgPidFile);
                } catch {}
              } else {
                try {
                  process.kill(pid, "SIGTERM");
                  console.log(
                    `\n${FG_GREEN}Sent SIGTERM to Telegram gateway (pid=${pid}).${RESET}\n`,
                  );
                } catch (e: any) {
                  console.log(
                    `\n${FG_YELLOW}Failed to signal process ${pid}: ${e.message}${RESET}\n`,
                  );
                }
                try {
                  fs.unlinkSync(tgPidFile);
                } catch {}
              }
            }
          } catch {
            console.log(`\n${FG_RED}Invalid PID file.${RESET}\n`);
            try {
              fs.unlinkSync(tgPidFile);
            } catch {}
          }
        }
      } else if (subCmd === "status") {
        if (!fs.existsSync(tgPidFile)) {
          console.log(
            `\n${FG_YELLOW}Telegram gateway is not running.${RESET}\n`,
          );
        } else {
          try {
            const pidData = JSON.parse(fs.readFileSync(tgPidFile, "utf-8"));
            let alive = false;
            try {
              process.kill(pidData.pid, 0);
              alive = true;
            } catch {}
            // Identity check (#1523): a recycled pid staying live must not
            // be reported as the gateway. Unverified liveness is painted
            // stale so the same cleanup path below discards the pid file.
            let verified = false;
            if (alive) {
              verified = telegramGatewayCmdlineVerified(pidData.pid);
            }
            if (alive && verified) {
              console.log(
                `\n${FG_GREEN}${BOLD}Telegram gateway is running${RESET}`,
              );
              console.log(`  ${FG_WHITE}PID:${RESET}      ${pidData.pid}`);
              if (pidData.bot_username)
                console.log(
                  `  ${FG_WHITE}Bot:${RESET}      @${pidData.bot_username}`,
                );
              if (pidData.daemon_pid)
                console.log(
                  `  ${FG_WHITE}Daemon:${RESET}   pid=${pidData.daemon_pid}`,
                );
              if (pidData.started_at)
                console.log(
                  `  ${FG_WHITE}Started:${RESET}  ${pidData.started_at}`,
                );
              console.log();
            } else {
              console.log(
                `\n${FG_YELLOW}Telegram gateway is not running (stale PID file${alive ? `: pid=${pidData.pid} was recycled` : ""}).${RESET}\n`,
              );
              try {
                fs.unlinkSync(tgPidFile);
              } catch {}
            }
          } catch {
            console.log(`\n${FG_RED}Invalid PID file.${RESET}\n`);
          }
        }
      } else {
        console.log(`\n${FG_ORANGE}${BOLD}Telegram Gateway${RESET}\n`);
        console.log(
          `  ${FG_WHITE}/telegram start${RESET}   ${DIM}Start the Telegram gateway${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}/telegram stop${RESET}    ${DIM}Stop the Telegram gateway${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}/telegram status${RESET}  ${DIM}Check gateway status${RESET}`,
        );
        console.log();
        console.log(`  ${DIM}Config in ~/.kervan/config.json:${RESET}`);
        console.log(`  ${DIM}{${RESET}`);
        console.log(`  ${DIM}  "telegram": {${RESET}`);
        console.log(`  ${DIM}    "token": "123456:ABC-DEF...",${RESET}`);
        console.log(`  ${DIM}    "allowedChatIds": [12345678]${RESET}`);
        console.log(`  ${DIM}  }${RESET}`);
        console.log(`  ${DIM}}${RESET}`);
        console.log();
        console.log(`  ${DIM}Or set TELEGRAM_BOT_TOKEN env var.${RESET}`);
        console.log();
      }
      ctx.printPrompt();
    },
  },
];

/**
 * `kervan doctor [--probe]`: host diagnostics for the Rust binary, config,
 * API credentials (optional authenticated provider probe), daemon socket and
 * sandbox backend. Exits non-zero when an essential check fails.
 */

import * as fs from "fs";
import * as path from "node:path";
import { IpcClient } from "../client.js";
import { connectUntilClosed, resolveDaemonConnectPath } from "../platform.js";
import type { HealthResult } from "../protocol/payloads.js";
import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_YELLOW,
  RESET,
} from "../colors.js";
import {
  configPath,
  kervanHomeOpt,
  loadConfig,
  resolveApiKey,
} from "../config.js";
import { selectCoreBinary } from "../coreBinary.js";
import { maskKeyDisplay } from "../onboard.js";
import { isLoopbackBaseUrl, probeProvider } from "../providerProbe.js";
import { daemonSocketStatus } from "../daemonStatus.js";
import { probeDaemonSocket } from "../daemon.js";

/**
 * The gate state printed by doctor comes from the config file this process
 * reads, not from the running daemon. Label it as such so a stale shell-value
 * is never mistaken for the live Trust Gate (#942 follow-up).
 */
export function formatTrustGateSummary(enabled: boolean): string {
  return `${enabled ? FG_GREEN + "✓" : FG_YELLOW + "○"}${RESET} Trust Gate (config file): ${enabled ? `${FG_GREEN}enabled` : `${FG_YELLOW}disabled (shadow mode)`}${RESET}`;
}

/** Print a divergence warning when doctor and the daemon read different files. */
export function formatConfigPathDivergence(
  localPath: string,
  daemonPath: string | null | undefined,
): string | null {
  if (!localPath || !daemonPath) return null;
  // Windows paths are case-insensitive: `C:\...` and `c:\...` are one file.
  const normalize = (p: string): string => {
    const resolved = path.resolve(p);
    return process.platform === "win32" ? resolved.toLowerCase() : resolved;
  };
  if (normalize(localPath) === normalize(daemonPath)) return null;
  return `${FG_YELLOW}⚠${RESET} Config Path: ${FG_YELLOW}divergent${RESET} ${DIM}(doctor reads ${localPath}; daemon uses ${daemonPath})${RESET}`;
}

export async function runDoctor(withProbe = false): Promise<boolean> {
  console.log(
    `\n${FG_ORANGE}${BOLD}Kervan System Diagnostics (doctor)${RESET}\n`,
  );

  let allGood = true;

  // 1. Rust Binary — hardened resolution reports which candidate won (#462).
  // A refusal (unsafe or missing binary) is one failed check among the rest,
  // never the end of the report: doctor is what the operator runs *because*
  // something is wrong (#712).
  const binary = selectCoreBinary();
  if (!binary.ok) {
    console.log(
      `  ${FG_RED}✗${RESET} Rust Core Binary: ${FG_RED}${binary.error.message}${RESET}`,
    );
    allGood = false;
  } else if (binary.found) {
    console.log(
      `  ${FG_GREEN}✓${RESET} Rust Core Binary: ${DIM}${binary.path}${RESET} ${DIM}(source: ${binary.source})${RESET}`,
    );
  } else {
    console.log(
      `  ${FG_RED}✗${RESET} Rust Core Binary: ${FG_RED}Not found at ${binary.path} (run \`cargo build --release\` in kervan-core)${RESET} ${DIM}(source: ${binary.source})${RESET}`,
    );
    allGood = false;
  }

  // 2. Config & Profiles
  const cfgPath = configPath();
  if (fs.existsSync(cfgPath)) {
    console.log(`  ${FG_GREEN}✓${RESET} Config File: ${DIM}${cfgPath}${RESET}`);
    try {
      const cfg = loadConfig(cfgPath, { strict: true });
      const profile = cfg.primary_profile ?? "primary";
      const model =
        cfg.model_profiles?.[profile]?.model ?? cfg.model ?? "default";
      console.log(
        `  ${FG_GREEN}✓${RESET} Primary Profile: ${FG_CYAN}${profile}${RESET} ${DIM}(${model})${RESET}`,
      );
      console.log(
        `  ${formatTrustGateSummary(cfg.trust_gate?.enabled === true)}`,
      );
    } catch {
      // Invalid JSON is an essential failure: doctor must not end "All checks
      // passed" while showing fallback defaults as if they were the config.
      allGood = false;
      console.log(
        `  ${FG_YELLOW}⚠${RESET} Config File: ${FG_YELLOW}Invalid JSON${RESET}`,
      );
    }
  } else {
    console.log(
      `  ${FG_YELLOW}○${RESET} Config File: ${DIM}Not created yet (${cfgPath})${RESET}`,
    );
  }

  // 3. API Credentials — resolved the same way the daemon resolves them
  // (profile key → legacy key → environment), with a masked display.
  const doctorCfg = loadConfig(cfgPath);
  const doctorPrimary = doctorCfg.primary_profile ?? "primary";
  const doctorProfile = doctorCfg.model_profiles?.[doctorPrimary];
  const doctorKey = resolveApiKey(doctorCfg);
  if (doctorKey) {
    const source = doctorProfile?.api_key
      ? `profile "${doctorPrimary}"`
      : doctorCfg.api_key
        ? "legacy config"
        : "environment";
    console.log(
      `  ${FG_GREEN}✓${RESET} API Credentials: ${FG_GREEN}Configured${RESET} ${DIM}(source: ${source}, ${maskKeyDisplay(doctorKey)})${RESET}`,
    );
  } else {
    console.log(
      `  ${FG_RED}✗${RESET} API Credentials: ${FG_RED}Missing — run \`kervan init\` (interactive provider setup)${RESET}`,
    );
    allGood = false;
  }

  // 3b. Optional live provider probe (--probe): free authenticated
  // metadata call, no billable completion.
  if (withProbe) {
    if (doctorKey) {
      try {
        const doctorBaseUrl = doctorProfile?.base_url ?? null;
        const probe = await probeProvider(
          {
            apiType:
              doctorProfile?.api_type ?? doctorCfg.api_type ?? "anthropic",
            baseUrl: doctorBaseUrl,
            apiKey: doctorKey,
            model: doctorProfile?.model ?? doctorCfg.model,
          },
          { allowInsecure: isLoopbackBaseUrl(doctorBaseUrl) },
        );
        const mark = probe.ok ? `${FG_GREEN}✓${RESET}` : `${FG_RED}✗${RESET}`;
        const modelNote =
          probe.modelFound === false
            ? ` ${FG_YELLOW}(model not in provider list)${RESET}`
            : "";
        console.log(
          `  ${mark} Provider Probe: ${probe.status} in ${probe.latencyMs}ms ${DIM}(${probe.endpoint})${RESET} — ${probe.detail}${modelNote}`,
        );
        if (!probe.ok) {
          allGood = false;
        }
      } catch (err) {
        console.log(
          `  ${FG_RED}✗${RESET} Provider Probe: unexpected failure — ${String(err)}`,
        );
        allGood = false;
      }
    } else {
      console.log(
        `  ${FG_YELLOW}○${RESET} Provider Probe: ${DIM}skipped (no credentials)${RESET}`,
      );
    }
  }

  // 4. Daemon & IPC Socket
  // Two independent sources feed this line — a cheap connect to the socket a
  // client would dial (the real liveness signal, never fs.existsSync) and the
  // live count from discoverDaemons() — so they are reconciled in one place
  // (daemonStatus.ts, issue #320). "Active" therefore means "a daemon
  // answered", it is never printed with a zero count, and a socket file with
  // nothing behind it reads as a stale socket *with its path* rather than as
  // a live daemon.
  const socketStatus = daemonSocketStatus(await probeDaemonSocket());
  const socketColor = socketStatus.level === "active" ? FG_GREEN : FG_YELLOW;
  console.log(
    `  ${socketColor}${socketStatus.mark}${RESET} Daemon Socket: ${socketColor}${socketStatus.text}${RESET}`,
  );
  const healthLog =
    socketStatus.level === "active" ? await probeDaemonLogHealth() : null;
  const homeRoot = kervanHomeOpt();
  const fallbackLogPath = homeRoot
    ? path.join(homeRoot, "logs", "daemon.log")
    : "";
  console.log(
    `  ${FG_CYAN}○${RESET} Daemon Log: ${DIM}${formatDaemonLogSummary(healthLog, fallbackLogPath)}${RESET}`,
  );
  const divergence = formatConfigPathDivergence(
    cfgPath,
    healthLog?.config_path,
  );
  if (divergence) {
    console.log(`  ${divergence}`);
  }

  // 5. Sandbox backend
  let hasBwrap = false;
  let hasDocker = false;
  try {
    const { execSync } = await import("child_process");
    try {
      execSync("which bwrap", { stdio: "ignore" });
      hasBwrap = true;
    } catch {}
    try {
      execSync("which docker", { stdio: "ignore" });
      hasDocker = true;
    } catch {}
  } catch {}

  if (hasBwrap) {
    console.log(
      `  ${FG_GREEN}✓${RESET} Sandbox Backend: ${FG_GREEN}Bubblewrap (bwrap) available${RESET}`,
    );
  } else if (hasDocker) {
    console.log(
      `  ${FG_GREEN}✓${RESET} Sandbox Backend: ${FG_GREEN}Docker available${RESET}`,
    );
  } else {
    console.log(
      `  ${FG_YELLOW}⚠${RESET} Sandbox Backend: ${DIM}Neither bwrap nor docker in PATH (direct execution mode)${RESET}`,
    );
  }

  console.log();
  if (allGood) {
    console.log(
      `  ${FG_GREEN}${BOLD}Status: All essential checks passed! Kervan is ready.${RESET}\n`,
    );
  } else {
    console.log(
      `  ${FG_RED}${BOLD}Status: Some essential checks failed. Please review errors above.${RESET}\n`,
    );
  }
  return allGood;
}

export function formatDaemonLogSummary(
  health: Pick<
    HealthResult,
    "log_sink" | "log_path" | "log_bytes" | "log_rotated_at"
  > | null,
  fallbackPath: string,
): string {
  if (health?.log_sink === "journal") {
    return "systemd journal (journalctl --user -u kervan.service)";
  }
  const hasFallback = fallbackPath !== "";
  const targetPath =
    health?.log_sink !== undefined
      ? (health.log_path ?? null)
      : hasFallback && fs.existsSync(fallbackPath)
        ? fallbackPath
        : null;
  if (!targetPath) {
    if (health?.log_sink) return `${health.log_sink} (no file path)`;
    return hasFallback
      ? `${fallbackPath} (not created yet)`
      : "unavailable (no state root)";
  }
  let bytes = health?.log_bytes ?? null;
  if (bytes === null) {
    try {
      bytes = fs.statSync(targetPath).size;
    } catch {
      bytes = null;
    }
  }
  const sizePart = bytes !== null ? ` (${(bytes / 1024).toFixed(1)} KB)` : "";
  const rotPart = health?.log_rotated_at
    ? `, rotated ${health.log_rotated_at}`
    : "";
  return `${targetPath}${sizePart}${rotPart}`;
}

async function probeDaemonLogHealth(): Promise<HealthResult | null> {
  const client = new IpcClient({ requestTimeoutMs: 1500 });
  try {
    if (
      !(await connectUntilClosed(
        client,
        resolveDaemonConnectPath(process.cwd()),
      ))
    ) {
      return null;
    }
    return await client.request<HealthResult>("health", {});
  } catch {
    return null;
  } finally {
    await client.disconnect();
  }
}

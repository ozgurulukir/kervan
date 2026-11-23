import type { IpcClient } from "../../client.js";
import type {
  ConfigReloadResult,
  SessionInfoResult,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";
import type { ProjectInfo } from "../types.js";
import type { GatewaySessionState } from "../commandBridge.js";

export type SessionRpcClient = Pick<IpcClient, "request">;

export async function handleGatewayShutdown(
  client: SessionRpcClient,
): Promise<string> {
  await client.request("shutdown");
  return "🛑 Daemon shutdown requested.";
}

export async function handleGatewaySession(
  args: string,
  client: SessionRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
  sessionState: GatewaySessionState,
): Promise<string> {
  const trimmed = args.trim().toLowerCase();
  if (trimmed === "list") {
    try {
      const res = await client.request<
        { projects: ProjectInfo[] } | ProjectInfo[]
      >("projectsList");
      const projects = Array.isArray(res) ? res : (res?.projects ?? []);
      if (projects.length === 0) {
        return "No active sessions found.";
      }
      let out = `📋 ${fmt.bold("Active Sessions")} (${projects.length})\n\n`;
      for (const p of projects) {
        const isCurrent =
          p.session_id === sessionState.currentSessionId ||
          p.id === sessionState.currentSessionId;
        const mark = isCurrent ? "▶ " : "• ";
        const name = p.name || p.id;
        out += `${mark}${fmt.bold(name)}`;
        if (p.session_id) {
          out += ` (${fmt.code(p.session_id)})`;
        }
        out += "\n";
        if (p.cwd || p.path) {
          out += `  Path: ${fmt.code(p.cwd ?? p.path ?? "")}\n`;
        }
        if (p.last_accessed) {
          out += `  Last Active: ${p.last_accessed}\n`;
        }
      }
      out += `\nUse ${fmt.code("/project focus <id|idx>")} to switch sessions.`;
      return out;
    } catch (err: any) {
      return formatError(
        "Failed to list sessions",
        err?.message || String(err),
      );
    }
  }

  try {
    const info = await client.request<SessionInfoResult>("session.info", {});
    let out = `🔧 ${fmt.bold("Session Info")}\n\n`;
    out += `• ${fmt.bold("ID")}: ${fmt.code(info.session_id ?? sessionState.currentSessionId ?? "?")}\n`;
    if (info.cwd) {
      out += `• ${fmt.bold("Working Dir")}: ${fmt.code(info.cwd)}\n`;
    }
    if (info.model) {
      out += `• ${fmt.bold("Model")}: ${fmt.code(info.model)}\n`;
    }
    if (info.message_count !== undefined) {
      out += `• ${fmt.bold("Turns")}: ${info.message_count}\n`;
    }
    if (info.client_count !== undefined) {
      out += `• ${fmt.bold("Active Clients")}: ${info.client_count}\n`;
    }
    if (info.created_at) {
      out += `• ${fmt.bold("Created At")}: ${info.created_at}\n`;
    }
    out += `\nUse ${fmt.code("/session list")} to list all sessions.`;
    return out;
  } catch (err: any) {
    return formatError(
      "Failed to fetch session info",
      err?.message || String(err),
    );
  }
}

export async function handleGatewayConfig(
  args: string,
  client: SessionRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const trimmed = args.trim();
  const parts = trimmed.split(/\s+/);
  const sub = parts[0]?.toLowerCase();

  if (sub === "reload") {
    try {
      const res = await client.request<ConfigReloadResult>("config.reload", {});
      if (res && typeof res.success === "boolean" && !res.success) {
        return formatError(
          "Failed to reload configuration",
          "daemon reported an unsuccessful reload",
        );
      }
      let out = `✓ ${fmt.bold("Configuration reloaded successfully")}`;
      if (
        Array.isArray(res?.non_reloadable_ignored) &&
        res.non_reloadable_ignored.length > 0
      ) {
        out += `\n\n⚠ Ignored (requires daemon restart):\n`;
        for (const item of res.non_reloadable_ignored) {
          out += `  • ${fmt.code(item)}\n`;
        }
      }
      return out.trim();
    } catch (err: any) {
      return formatError(
        "Failed to reload configuration",
        err?.message || String(err),
      );
    }
  }

  if (sub === "show" || sub === "" || sub === "info") {
    try {
      // The daemon returns its full config document; only the headline
      // fields below are rendered, so the payload stays untyped here.
      const cfg = await client.request<any>("config.show", {});
      let out = `⚙️ ${fmt.bold("Configuration Overview")}\n\n`;
      if (cfg?.model) {
        out += `• ${fmt.bold("Model")}: ${fmt.code(cfg.model)}\n`;
      }
      if (cfg?.primary_profile) {
        out += `• ${fmt.bold("Profile")}: ${fmt.code(cfg.primary_profile)}\n`;
      }
      if (cfg?.mesh) {
        out += `• ${fmt.bold("Mesh Enabled")}: ${cfg.mesh.enabled ? "yes" : "no"}\n`;
      }
      out += `\nUse ${fmt.code("/config reload")} to reload configuration from disk.`;
      return out;
    } catch (err: any) {
      return formatError(
        "Failed to read configuration",
        err?.message || String(err),
      );
    }
  }

  return `Usage: ${fmt.code("/config [reload|show]")}`;
}

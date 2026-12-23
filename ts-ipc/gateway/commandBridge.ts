/**
 * Unified Gateway Command Bridge.
 *
 * Implements slash command dispatch, RPC execution via IpcClient, and
 * presentation formatting parameterized by ChannelFormatter.
 */

import type { ChannelFormatter } from "./formatters/index.js";
import { plainFormatter } from "./formatters/plain.js";
import { handleGatewayMesh } from "./commands/mesh.js";
import {
  CANONICAL_COMMAND_REGISTRY,
  isPrivilegedCommand,
} from "./commands/registry.js";
import { handleGatewayCatalog } from "./commands/catalog.js";
import { handleGatewayTeam } from "./commands/team.js";
import {
  formatTeamCardMarkdown,
  formatTeamListMarkdown,
  formatTeamResultsMarkdown,
  formatTeamRunResultMarkdown,
} from "./commands/teamRender.js";
import { handleGatewayFind } from "./commands/find.js";
import { handleGatewayEvolution } from "./commands/evolution.js";
import { handleGatewayMemory, handleGatewayRate } from "./commands/memory.js";
import {
  formatProjectStatusMarkdown,
  formatProjectsMarkdown,
  handleGatewayBack,
  handleGatewayHome,
  handleGatewayProjects,
  tokenizeArgs,
} from "./commands/projects.js";
import {
  formatTasksMarkdown,
  handleGatewayTask,
  handleGatewayTaskStop,
  handleGatewayTasks,
} from "./commands/tasks.js";
import { formatCronListMarkdown, handleGatewayCron } from "./commands/cron.js";
import { formatWakeListMarkdown, handleGatewayWake } from "./commands/wake.js";
import { handleGatewaySpec } from "./commands/spec.js";
import {
  renderCompact,
  renderGitCommit,
  renderGitDiff,
  renderGitStatus,
  renderHelp,
  renderHistory,
  renderPlugins,
  renderSkills,
  renderStatus,
  renderTools,
} from "./commands/render.js";
import {
  formatSpecListMarkdown,
  formatSpecRunMarkdown,
  formatSpecShowMarkdown,
  formatSpecStatusMarkdown,
} from "./commands/spec.js";
import {
  handleGatewayConfig,
  handleGatewaySession,
  handleGatewayShutdown,
} from "./commands/session.js";
import { handleGatewayTrust } from "./commands/trust.js";
import { parsePositiveInt } from "../cli/flagParser.js";
import {
  handleGatewayCatalogHistory,
  handleGatewayCatalogInspect,
  handleGatewayCatalogStatus,
  handleGatewayCatalogWhy,
} from "./commands/catalogDetail.js";
import type {
  BackgroundTaskPayload,
  CronJobPayload,
  RecentTeamSummary,
  SpecRunResult,
  SpecSummaryPayload,
  SpecTaskProgress,
  TeamResultsResult,
  TeamSpawnAndRunResult,
  WakeSubscriptionPayload,
} from "../protocol/payloads.js";
import type {
  ActiveTeamSummary,
  CommandDefinition,
  CompactResult,
  DaemonInfo,
  DaemonMetrics,
  GatewayAuthContext,
  GitCommitResult,
  GitDiffResult,
  GitStatusResult,
  HistoryEntry,
  PluginInfo,
  ProjectInfo,
  SkillInfo,
  TeamDetail,
  TeamListItem,
  TeamSummary,
  ToolInfo,
} from "./types.js";
import {
  formatMcpServers,
  formatSearchResults as formatSearchResultsShared,
  formatToolHealth,
  type IpcMethodMap,
  type IpcMethodName,
} from "../index.js";

export {
  CANONICAL_COMMAND_REGISTRY,
  isPrivilegedCommand,
  renderHelp,
  tokenizeArgs,
};

export interface IpcTarget {
  connected?: boolean;
  /**
   * Keyed-only (#987): method name and payloads check against
   * `IpcMethodMap`. There is deliberately no string-typed escape-hatch
   * overload — with one present, a wrongly-typed params object silently
   * falls back to it instead of failing typecheck. Dynamic dispatch stays
   * on `IpcClient.request`/`call`, whose overloads keep the hatch.
   */
  request<M extends IpcMethodName>(
    method: M,
    params?: IpcMethodMap[M]["params"],
    timeoutMs?: number,
  ): Promise<IpcMethodMap[M]["result"]>;
}

/**
 * Parse a message text into command name and arguments.
 * Returns null if the text is not a slash command (leading whitespace or a
 * lone `/` with no command name disqualifies it). A trailing `@botname`
 * suffix (Telegram group addressing, `/model@kervan_bot`) is stripped.
 */
export function parseCommand(
  text: string,
): { command: string; args: string } | null {
  if (!text || !text.startsWith("/")) return null;
  const trimmed = text.trim();
  const wsIdx = trimmed.search(/\s/);
  const rawName = (
    wsIdx === -1 ? trimmed : trimmed.slice(0, wsIdx)
  ).toLowerCase();
  const name = rawName.replace(/@[a-z0-9_]+$/, "");
  if (name === "/") return null;
  return {
    command: name,
    args: wsIdx === -1 ? "" : trimmed.slice(wsIdx + 1).trim(),
  };
}

/**
 * Extract a trailing `@botname` mention (lowercased) from a slash command
 * token, or null if not a slash command or no valid `@[a-z0-9_]+` suffix.
 * Mirrors Rust `extract_bot_mention` in `kervan-web/src/commands/registry.rs`.
 */
export function extractBotMention(text: string): string | null {
  if (!text || !text.startsWith("/")) return null;
  const trimmed = text.trim();
  const wsIdx = trimmed.search(/\s/);
  const rawName = (
    wsIdx === -1 ? trimmed : trimmed.slice(0, wsIdx)
  ).toLowerCase();
  const match = /@([a-z0-9_]+)$/.exec(rawName);
  return match && match.index > 1 ? match[1] : null;
}

/**
 * Check whether a message text starts with a registered slash command.
 */
export function isRegisteredCommand(
  commandOrText: string,
  registry: Record<string, CommandDefinition> = CANONICAL_COMMAND_REGISTRY,
): boolean {
  if (Object.hasOwn(registry, commandOrText)) return true;
  const parsed = parseCommand(commandOrText);
  if (!parsed) return false;
  return Object.hasOwn(registry, parsed.command);
}

/**
 * Cross-dispatch project navigation state for the command bridge.
 *
 * Gateways typically construct a fresh `GatewayCommandBridge` per dispatch
 * (the IPC client may reconnect between commands), so the stateful commands
 * (/projects switch/status, /home, /back) only keep their memory if the
 * adapter supplies one shared `GatewaySessionState` per long-lived
 * conversation surface — one per WebSocket connection on web, one per
 * process for single-bot gateways. Omitted, the bridge behaves exactly as
 * before (fresh, stateless-per-instance).
 */
export interface GatewaySessionState {
  lastProjectSession: string | null;
  lastProjectId: string | null;
  currentSessionId: string;
}

/**
 * Core command bridge implementing business logic for all slash commands.
 */
export class GatewayCommandBridge {
  private readonly sessionState: GatewaySessionState;

  constructor(
    protected client: IpcTarget,
    public formatter: ChannelFormatter = plainFormatter,
    initialSessionId: string = "home",
    state?: GatewaySessionState,
  ) {
    // When a shared state object is supplied, the caller owns the session
    // lifecycle; `initialSessionId` was already baked into it at creation
    // and must not reset `currentSessionId` on every dispatch.
    this.sessionState = state ?? {
      lastProjectSession: null,
      lastProjectId: null,
      currentSessionId: initialSessionId,
    };
  }

  get lastProjectSession(): string | null {
    return this.sessionState.lastProjectSession;
  }

  set lastProjectSession(value: string | null) {
    this.sessionState.lastProjectSession = value;
  }

  get lastProjectId(): string | null {
    return this.sessionState.lastProjectId;
  }

  set lastProjectId(value: string | null) {
    this.sessionState.lastProjectId = value;
  }

  get currentSessionId(): string {
    return this.sessionState.currentSessionId;
  }

  set currentSessionId(value: string) {
    this.sessionState.currentSessionId = value;
  }

  /**
   * Dispatch a slash command to its corresponding handler.
   */
  async dispatch(
    name: string,
    args: string = "",
    control?: IpcTarget,
    auth?: GatewayAuthContext,
  ): Promise<string | null> {
    const cmd = name.toLowerCase();
    if (auth && !auth.isPrivateChat && isPrivilegedCommand(cmd)) {
      return `🔒 ${cmd} is only available in a direct message (privileged command).`;
    }
    switch (cmd) {
      case "/compact":
        return this.handleCompact();
      case "/think":
        return this.handleThink();
      case "/model":
        return this.handleModel(args);
      case "/history":
        return this.handleHistory(args);
      case "/search":
        return this.handleSearch(args);
      case "/find":
        return this.handleFind(args);
      case "/mesh":
        return this.handleMesh(args);
      case "/export":
        return this.handleExport(args);
      case "/abort":
        return this.handleAbort(control);
      case "/git":
        return this.handleGit();
      case "/diff":
        return this.handleDiff();
      case "/commit":
        return this.handleCommit(args);
      case "/tools":
        return this.handleTools();
      case "/health":
        return this.handleHealth(args);
      case "/mcp":
        return this.handleMcp(args);
      case "/skills":
        return this.handleSkills();
      case "/plugins":
        return this.handlePlugins();
      case "/project":
      case "/projects":
        return this.handleProjects(args);
      case "/home":
        return this.handleHome();
      case "/back":
        return this.handleBack();
      case "/task":
        return this.handleTask(args);
      case "/tasks":
        return this.handleTasks();
      case "/task_stop":
        return this.handleTaskStop(args);
      case "/cron":
        return this.handleCron(args);
      case "/wake":
        return this.handleWake(args);
      case "/spec":
        return this.handleSpec(args);
      case "/memory":
        return this.handleMemory(args);
      case "/rate":
        return this.handleRate(args);
      case "/evolution":
        return this.handleEvolution(args);
      case "/team":
        return this.handleTeam(args);
      case "/catalog":
        return this.handleCatalog(args);
      case "/session":
        return this.handleSession(args);
      case "/sessions":
        return this.handleSession(args || "list");
      case "/config":
        return this.handleConfig(args);
      case "/trust":
        return this.handleTrust(args);
      case "/shutdown":
        return this.handleShutdown();
      case "/quit":
        return "Disconnected gateway (daemon stays running).";
      case "/clear":
        return this.handleClear();
      case "/help":
        return this.formatHelp();
      case "/status":
        return this.formatStatus();
      case "/start":
        return "⛵ Welcome to Kervan!\n\nSend a message to chat with the AI, or use slash commands.\nType /help to see all available commands.";
      default:
        return null;
    }
  }

  // ── Format Helpers ──────────────────────────────────────────────────────────

  formatTasks(tasks: BackgroundTaskPayload[]): string {
    return formatTasksMarkdown(tasks, this.formatter);
  }

  formatCronList(crons: CronJobPayload[]): string {
    return formatCronListMarkdown(crons, this.formatter);
  }

  formatProjects(projects: ProjectInfo[], current?: string): string {
    return formatProjectsMarkdown(projects, current, this.formatter);
  }

  formatProjectStatus(statusData: {
    project: ProjectInfo;
    active_teams?: ActiveTeamSummary[];
    recent_teams?: RecentTeamSummary[];
  }): string {
    return formatProjectStatusMarkdown(statusData, this.formatter);
  }

  formatSpecList(specs: SpecSummaryPayload[]): string {
    return formatSpecListMarkdown(specs, this.formatter);
  }

  formatSpecShow(spec: SpecSummaryPayload): string {
    return formatSpecShowMarkdown(spec, this.formatter);
  }

  formatSpecStatus(name: string, progress: SpecTaskProgress): string {
    return formatSpecStatusMarkdown(name, progress, this.formatter);
  }

  formatSpecRun(result: SpecRunResult): string {
    return formatSpecRunMarkdown(result, this.formatter);
  }

  formatError(title: string, detail?: string): string {
    return `❌ ${this.formatter.bold(title)}${detail ? `\n${detail}` : ""}`;
  }

  formatTools(tools: ToolInfo[], count?: number): string {
    return renderTools(tools, count, this.formatter);
  }

  formatSkills(skills: SkillInfo[], count?: number): string {
    return renderSkills(skills, count, this.formatter);
  }

  formatPlugins(plugins: PluginInfo[], count?: number): string {
    return renderPlugins(plugins, count, this.formatter);
  }

  formatCompact(result: CompactResult): string {
    return renderCompact(result, this.formatter);
  }

  formatGitStatus(result: GitStatusResult): string {
    return renderGitStatus(result, this.formatter);
  }

  formatGitDiff(result: GitDiffResult): string {
    return renderGitDiff(result, this.formatter);
  }

  formatGitCommit(result: GitCommitResult): string {
    return renderGitCommit(result, this.formatter);
  }

  formatHistory(entries: HistoryEntry[]): string {
    return renderHistory(entries, this.formatter);
  }

  formatHelp(
    registry: Record<string, CommandDefinition> = CANONICAL_COMMAND_REGISTRY,
  ): string {
    return renderHelp(registry, this.formatter);
  }

  formatStatus(
    daemonInfo?: DaemonInfo | null,
    metrics?: DaemonMetrics,
    extra?: Record<string, string>,
  ): string {
    return renderStatus(
      this.client.connected ?? true,
      daemonInfo,
      metrics,
      extra,
      this.formatter,
    );
  }

  // ── Command Handlers ────────────────────────────────────────────────────────

  async handleCompact(): Promise<string> {
    const result = await this.client.request("compact");
    return this.formatCompact(result);
  }

  async handleThink(): Promise<string> {
    return (
      `🧠 ${this.formatter.bold("Extended Thinking")}\n\n` +
      "Just send a message describing what needs deep thought.\n" +
      "The AI will analyze and reason in more detail.\n\n" +
      "For example:\n" +
      "• Ask a complex question directly\n" +
      "• Ask for an analysis of a piece of code\n" +
      "• Ask for a math problem to be solved step by step"
    );
  }

  async handleModel(args = ""): Promise<string> {
    const trimmed = args.trim();
    if (!trimmed) {
      return (
        `🤖 ${this.formatter.bold("Model Info")}\n\n` +
        "Ask the AI directly for current model info.\n\n" +
        `Usage: ${this.formatter.code("/model <model-name>")} to switch model`
      );
    }
    const result = await this.client.request("switchModel", {
      model: trimmed,
    });
    return `✅ ${this.formatter.bold("Switched to model:")} ${result.model}`;
  }

  async handleHistory(args = ""): Promise<string> {
    const raw = args.trim();
    const count = raw === "" ? 10 : parsePositiveInt(raw);
    if (count === null) {
      return this.formatError(
        "Invalid count",
        `Usage: ${this.formatter.code("/history [n]")} (positive integer)`,
      );
    }
    const result = await this.client.request("talkTail", { count });
    return this.formatHistory(result.messages);
  }

  async handleClear(): Promise<string> {
    const res = await this.client.request("clearSession");
    return `🗑️ ${this.formatter.bold("Session Cleared")}\n\nRemoved ${res.messages_removed} messages.`;
  }

  async handleExport(outputPath?: string): Promise<string> {
    const params = outputPath ? { output_path: outputPath } : {};
    const result = await this.client.request("export", params);
    const sizeKb = (result.size_bytes / 1024).toFixed(1);
    return (
      `📄 ${this.formatter.bold("Conversation Exported")}\n\n` +
      `File: ${this.formatter.code(result.file_path)}\n` +
      `Messages: ${result.message_count}\n` +
      `Size: ${sizeKb} KB`
    );
  }

  async handleSearch(query: string): Promise<string> {
    const q = query.trim();
    if (!q) {
      return this.formatError(
        "Missing query",
        `Usage: ${this.formatter.code("/search <query>")}`,
      );
    }
    const result = await this.client.request("searchHistory", { query: q });
    return formatSearchResultsShared(result.results, q, {
      maxChars: 3800,
      emptyMessage: () => "No matches found in conversation history.",
      header: (queryStr, n) => `🔍 Search results: "${queryStr}" (${n})\n\n`,
      userLabel: "👤",
      assistantLabel: "🤖",
      truncatedMarker: "\n\n… [results truncated]",
    });
  }

  async handleFind(args: string): Promise<string> {
    return handleGatewayFind(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleMesh(args: string): Promise<string> {
    return handleGatewayMesh(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleTools(): Promise<string> {
    const res = await this.client.request("listTools");
    return this.formatTools(res.tools);
  }

  async handleHealth(args = ""): Promise<string> {
    const data = await this.client.request("toolHealth");
    return formatToolHealth(data, { verbose: args.trim() === "all" });
  }

  async handleSkills(): Promise<string> {
    const res = await this.client.request("listSkills");
    return this.formatSkills(res.skills);
  }

  async handleMcp(args = ""): Promise<string> {
    const parts = args.trim().split(/\s+/).filter(Boolean);
    if (parts[0]?.toLowerCase() === "refresh") {
      const server = parts[1];
      const res = await this.client.request(
        "mcpRefresh",
        server ? { server } : {},
      );
      // The wire carries the refreshed servers with their runtime states
      // (shared_client/mcp.rs: `{servers, count}`) — never a phantom
      // `refreshed`/`error_count` pair.
      const failed = res.servers.filter((s) => s.runtime?.state === "failed");
      const lines = [
        `Servers: ${res.servers.map((s) => s.name).join(", ") || "none"}`,
      ];
      if (failed.length > 0) {
        lines.push(`Failed: ${failed.map((s) => s.name).join(", ")}`);
      }
      return `🔄 ${this.formatter.bold("MCP Refreshed")}\n\n${lines.join("\n")}`;
    }
    const result = await this.client.request("listMcpServers");
    return formatMcpServers(result);
  }

  async handlePlugins(): Promise<string> {
    const res = await this.client.request("listPlugins");
    return this.formatPlugins(res.plugins);
  }

  async handleGit(): Promise<string> {
    const result = await this.client.request("gitStatus");
    return this.formatGitStatus(result);
  }

  async handleDiff(): Promise<string> {
    const result = await this.client.request("gitDiff");
    return this.formatGitDiff(result);
  }

  async handleCommit(message: string): Promise<string> {
    const msg = message.trim();
    if (!msg) {
      return this.formatError(
        "Missing commit message",
        `Usage: ${this.formatter.code("/commit <message>")}`,
      );
    }
    const result = await this.client.request("gitCommit", {
      message: msg,
    });
    return this.formatGitCommit(result);
  }

  async handleAbort(control?: IpcTarget): Promise<string> {
    const target = control ?? this.client;
    await target.request("abort");
    return "⛔ Current task aborted.";
  }

  async handleProjects(args = ""): Promise<string> {
    return handleGatewayProjects(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
      this.sessionState,
    );
  }

  async handleHome(): Promise<string> {
    return handleGatewayHome(this.client, this.formatter, this.sessionState);
  }

  async handleBack(): Promise<string> {
    return handleGatewayBack(
      this.client,
      this.formatter,
      this.formatError.bind(this),
      this.sessionState,
    );
  }

  async handleTask(args: string): Promise<string> {
    return handleGatewayTask(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleTasks(): Promise<string> {
    return handleGatewayTasks(this.client, this.formatter);
  }

  async handleTaskStop(taskId: string): Promise<string> {
    return handleGatewayTaskStop(
      taskId,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleCron(args = ""): Promise<string> {
    return handleGatewayCron(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleWake(args = ""): Promise<string> {
    return handleGatewayWake(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  formatWakeList(subs: WakeSubscriptionPayload[]): string {
    return formatWakeListMarkdown(subs, this.formatter);
  }

  async handleSpec(args = ""): Promise<string> {
    return handleGatewaySpec(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleMemory(args = ""): Promise<string> {
    return handleGatewayMemory(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleRate(args = ""): Promise<string> {
    return handleGatewayRate(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleEvolution(args = ""): Promise<string> {
    return handleGatewayEvolution(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleTeam(args = ""): Promise<string> {
    return handleGatewayTeam(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  formatTeamList(teams: TeamListItem[]): string {
    return formatTeamListMarkdown(teams, this.formatter);
  }

  // Gateway-friendly mirror of the CLI's renderTeamResults (teamResults.ts is
  // ANSI-rich and CLI-owned); same layout, formatter primitives instead.
  formatTeamResults(res: TeamResultsResult): string {
    return formatTeamResultsMarkdown(res, this.formatter);
  }

  formatTeamCard(team: TeamDetail, summary?: TeamSummary): string {
    return formatTeamCardMarkdown(team, summary, this.formatter);
  }

  formatTeamRunResult(
    result: TeamSpawnAndRunResult,
    mode: string,
    task: string,
    project?: string,
  ): string {
    return formatTeamRunResultMarkdown(
      result,
      mode,
      task,
      project,
      this.formatter,
    );
  }

  async handleCatalog(args = ""): Promise<string> {
    const parts = args.trim().split(/\s+/).filter(Boolean);
    const subcmd = parts[0]?.toLowerCase() || "list";

    if (subcmd === "status" || subcmd === "freshness") {
      const target = parts[1];
      if (!target) {
        return "Usage: /catalog status <urn_or_path>";
      }
      return handleGatewayCatalogStatus(
        target,
        this.client,
        this.formatter,
        this.formatError.bind(this),
      );
    }

    if (subcmd === "get" || subcmd === "inspect") {
      const target = parts[1];
      if (!target) {
        return "Usage: /catalog inspect <urn_or_path>";
      }
      return handleGatewayCatalogInspect(
        target,
        this.client,
        this.formatter,
        this.formatError.bind(this),
      );
    }

    if (subcmd === "history" || subcmd === "why") {
      let target: string | undefined;
      let at: string | undefined;

      for (let i = 1; i < parts.length; i++) {
        if (parts[i] === "--at" && i + 1 < parts.length) {
          at = parts[i + 1];
          i++;
        } else if (!target && !parts[i].startsWith("--")) {
          target = parts[i];
        }
      }

      if (!target) {
        return subcmd === "history"
          ? "Usage: /catalog history <urn_or_path> [--at <spec>]"
          : "Usage: /catalog why <urn_or_path> [--at <spec>]";
      }

      return subcmd === "history"
        ? handleGatewayCatalogHistory(
            target,
            at,
            this.client,
            this.formatter,
            this.formatError.bind(this),
          )
        : handleGatewayCatalogWhy(
            target,
            at,
            this.client,
            this.formatter,
            this.formatError.bind(this),
          );
    }

    return handleGatewayCatalog(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleShutdown(): Promise<string> {
    return handleGatewayShutdown(this.client);
  }

  async handleSession(args: string = ""): Promise<string> {
    return handleGatewaySession(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
      this.sessionState,
    );
  }

  async handleConfig(args: string = ""): Promise<string> {
    return handleGatewayConfig(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  /**
   * /trust list | add <path> [--scope full|read-only] | revoke <path|sha256>
   *
   * Operator command over the workspace trust registry. Grants persist to
   * the GLOBAL config only; the `via` audit label records this surface
   * ("gateway") without affecting the decision. No prompt or inline
   * confirmation here on purpose: chat-surface trust grants are explicit
   * typed commands, not reflexive taps.
   */
  async handleTrust(args: string = ""): Promise<string> {
    return handleGatewayTrust(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }
}

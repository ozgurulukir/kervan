/**
 * Unified Gateway Command Bridge.
 *
 * Implements slash command dispatch, RPC execution via IpcClient, and
 * presentation formatting parameterized by ChannelFormatter.
 */

import type { ChannelFormatter } from "./formatters/index.js";
import { plainFormatter } from "./formatters/plain.js";
import { handleGatewayMesh } from "./commands/mesh.js";
import { handleGatewayCatalog } from "./commands/catalog.js";
import { handleGatewayTeam } from "./commands/team.js";
import {
  formatTeamCardMarkdown,
  formatTeamListMarkdown,
  formatTeamResultsMarkdown,
  formatTeamRunResultMarkdown,
} from "./commands/teamRender.js";
import { handleGatewayFind } from "./commands/find.js";
import { handleGatewayMemory, handleGatewayRate } from "./commands/memory.js";
import {
  formatProjectStatusMarkdown,
  formatProjectsMarkdown,
  handleGatewayBack,
  handleGatewayHome,
  handleGatewayProjects,
} from "./commands/projects.js";
import {
  formatTasksMarkdown,
  handleGatewayTask,
  handleGatewayTaskStop,
  handleGatewayTasks,
} from "./commands/tasks.js";
import { formatCronListMarkdown, handleGatewayCron } from "./commands/cron.js";
import { formatWakeListMarkdown, handleGatewayWake } from "./commands/wake.js";
import type {
  BackgroundTaskPayload,
  CronJobPayload,
  RecentTeamSummary,
  SpecListResult,
  SpecNewResult,
  SpecRunResult,
  SpecShowResult,
  SpecStatusResult,
  SpecSummaryPayload,
  SpecTaskProgress,
  TeamResultsResult,
  TeamSpawnAndRunResult,
  TrustListResult,
  TrustWorkspace,
  WakeSubscriptionPayload,
} from "../protocol/payloads.js";
import type {
  ActiveTeamSummary,
  CommandDefinition,
  CompactResult,
  DaemonInfo,
  DaemonMetrics,
  ExportResult,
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
  type CatalogHistoryResult,
  type CatalogWhyResult,
  type McpServerList,
  type SearchResult,
  type ToolHealthData,
} from "../index.js";

export interface IpcTarget {
  connected?: boolean;
  request<T = any>(method: string, params?: unknown): Promise<T>;
}

export const CANONICAL_COMMAND_REGISTRY: Record<string, CommandDefinition> = {
  "/tools": { description: "List registered tools" },
  "/health": {
    description: "Tool health status",
    usage: "/health [all]",
  },
  "/skills": { description: "List loaded skills" },
  "/mcp": {
    description: "MCP servers (live state)",
    usage: "/mcp [refresh [server]]",
  },
  "/plugins": { description: "List installed plugins" },
  "/compact": { description: "Compact conversation context" },
  "/think": { description: "Toggle extended thinking mode tips" },
  "/model": {
    description: "View or switch model",
    usage: "/model [name]",
  },
  "/diff": { description: "Show git diff" },
  "/commit": {
    description: "Commit git changes",
    usage: "/commit <message>",
  },
  "/git": { description: "Show git status" },
  "/abort": { description: "Abort the current task" },
  "/help": { description: "Show available commands" },
  "/status": { description: "Show gateway and daemon status" },
  "/start": { description: "Show the welcome message" },
  "/clear": { description: "Clear the current session conversation" },
  "/shutdown": { description: "Shut down the daemon" },
  "/quit": {
    description: "Disconnect gateway; daemon stays running",
    usage: "Disconnect gateway",
  },
  "/memory": {
    description: "Manage long-term memory",
    usage: "/memory list|add <text>|delete <id>|clear|stats|archive",
  },
  "/cron": {
    description: "Scheduled cron jobs",
    usage: "/cron list|add|remove|toggle",
  },
  "/wake": {
    description: "Event-driven wake subscriptions",
    usage: "/wake list|history|remove|toggle",
  },
  "/projects": {
    description: "Manage projects and background fleet",
    usage:
      "/projects [list|focus <id|idx>|status <id|idx>|new <path>|desc <id>]",
  },
  "/project": {
    description: "Manage projects and background fleet",
    usage:
      "/project [list|focus <id|idx>|status <id|idx>|new <path>|desc <id>]",
  },
  "/home": {
    description: "Switch to Home HQ orchestrator session",
    usage: "/home",
  },
  "/back": {
    description: "Switch back to the previous project session",
    usage: "/back",
  },
  "/task": {
    description: "Background tasks: create, list, status, stop",
    usage: "/task <description> | run|list|status|stop",
  },
  "/tasks": { description: "List background tasks" },
  "/task_stop": {
    description: "Stop a background task",
    usage: "/task_stop <id>",
  },
  "/history": {
    description: "Recent conversation",
    usage: "/history [n]",
  },
  "/export": {
    description: "Export conversation history",
    usage: "/export [path]",
  },
  "/search": {
    description: "Search conversation history",
    usage: "/search <query>",
  },
  "/find": {
    description: "Omni-discovery across memory, decisions, and deliverables",
    usage:
      "/find <query> [--scope all|memory|deliverable|decision|incident|mesh] [--mesh] [--cross-project] [--limit N]",
  },
  "/mesh": {
    description:
      "Inspect fleet mesh status, discover peers, and manage trust tiers",
    usage:
      "/mesh [status|peers|scan|pending|pair <endpoint|alias>|approve <id>|reject <id>|block <id>|unblock <id>]",
  },
  "/spec": {
    description: "Spec-driven development workflow",
    usage: "/spec list|new|show|status|run|edit",
  },
  "/team": {
    description: "Multi-agent team workflow orchestration",
    usage:
      "/team list | /team run <template|task> | /team status <id> | /team results <id> | /team pause <id> | /team resume <id> | /team abort <id>",
  },
  "/rate": {
    description: "Rate the last assistant response",
    usage: "/rate good|bad|neutral",
  },
  "/catalog": {
    description:
      "Query central catalog, asset history, freshness causality, and extracted decisions",
    usage:
      "/catalog [list [category]|status <target>|inspect <target>|search <query>|history <target> [--at <spec>]|why <target> [--at <spec>]|decisions]",
  },
  "/session": {
    description: "Session info and list: /session [list|info]",
    usage: "/session [list|info]",
  },
  "/sessions": {
    description: "List active sessions (alias for /session list)",
    usage: "/sessions",
  },
  "/config": {
    description: "View or reload configuration: /config [reload|show]",
    usage: "/config [reload|show]",
  },
  "/trust": {
    description:
      "Workspace trust registry (authenticated operator command; grants persist to the global config)",
    usage:
      "/trust list | add <path> [--scope full|read-only] | revoke <path|sha256>",
  },
};

/**
 * Parse a message text into command name and arguments.
 * Returns null if the text is not a slash command.
 */
export function parseCommand(
  text: string,
): { command: string; args: string } | null {
  if (!text || !text.startsWith("/")) return null;
  const trimmed = text.trim();
  const spaceIdx = trimmed.indexOf(" ");
  if (spaceIdx === -1) {
    return { command: trimmed.toLowerCase(), args: "" };
  }
  return {
    command: trimmed.slice(0, spaceIdx).toLowerCase(),
    args: trimmed.slice(spaceIdx + 1).trim(),
  };
}

/**
 * Check whether a message text starts with a registered slash command.
 */
export function isRegisteredCommand(
  commandOrText: string,
  registry: Record<string, CommandDefinition> = CANONICAL_COMMAND_REGISTRY,
): boolean {
  if (commandOrText in registry) return true;
  const parsed = parseCommand(commandOrText);
  if (!parsed) return false;
  return parsed.command in registry;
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
  ): Promise<string | null> {
    const cmd = name.toLowerCase();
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

  formatTools(tools: ToolInfo[], count?: number): string {
    const total = count ?? tools.length;
    if (total === 0) return "No tools registered.";

    const groups: Record<string, ToolInfo[]> = {};
    for (const t of tools) {
      const type = t.type || "other";
      if (!groups[type]) groups[type] = [];
      groups[type].push(t);
    }

    let out = `🔧 ${this.formatter.bold("Registered Tools")} (${total})\n\n`;
    for (const [type, items] of Object.entries(groups)) {
      out += `── ${type} (${items.length}) ──\n`;
      for (const t of items) {
        const desc = t.description
          ? t.description.length > 60
            ? t.description.slice(0, 60) + "…"
            : t.description
          : "";
        out += `• ${this.formatter.code(t.name)}  ${desc}\n`;
      }
      out += "\n";
    }
    return this.formatter.truncate(out.trimEnd());
  }

  formatSkills(skills: SkillInfo[], count?: number): string {
    const total = count ?? skills.length;
    if (total === 0) return "No skills loaded.";
    let out = `📚 ${this.formatter.bold("Loaded Skills")} (${total})\n\n`;
    for (const s of skills) {
      const originTag = s.origin ? ` · ${s.origin}` : "";
      out += `• ${this.formatter.code(s.name)} [${s.source}${originTag}]\n`;
      if (s.description) {
        out += `  ${s.description}\n`;
      }
    }
    return this.formatter.truncate(out.trimEnd());
  }

  formatPlugins(plugins: PluginInfo[], count?: number): string {
    const total = count ?? plugins.length;
    if (total === 0) return "No plugins installed.";
    let out = `🧩 ${this.formatter.bold("Installed Plugins")} (${total})\n\n`;
    for (const p of plugins) {
      const ver = p.version ? ` v${p.version}` : "";
      const features: string[] = [];
      if (p.has_tools) features.push("tools");
      if (p.has_skills) features.push("skills");
      if (p.has_mcp) features.push("mcp");
      const featureStr = features.length > 0 ? ` (${features.join(", ")})` : "";
      out += `• ${this.formatter.code(p.name + ver)} [${p.source}]${featureStr}\n`;
      if (p.description) {
        out += `  ${p.description}\n`;
      }
    }
    return this.formatter.truncate(out.trimEnd());
  }

  formatCompact(result: CompactResult): string {
    const pct =
      result.tokens_before > 0
        ? ((result.tokens_saved / result.tokens_before) * 100).toFixed(0)
        : "0";
    return (
      `🗜️ ${this.formatter.bold("Context Compacted")}\n\n` +
      `Before  ${result.tokens_before.toLocaleString()} tokens\n` +
      `After   ${result.tokens_after.toLocaleString()} tokens\n` +
      `Saved   ${result.tokens_saved.toLocaleString()} tokens (${pct}%)\n` +
      `Summary ${result.summary_tokens.toLocaleString()} tokens`
    );
  }

  formatGitStatus(result: GitStatusResult): string {
    const branch = result.branch ?? "(detached)";
    let out = `📂 ${this.formatter.bold("Git Status")}\n\nBranch: ${this.formatter.code(branch)}\n`;
    if (result.staged_files.length > 0) {
      out += `\nStaged files (${result.staged_files.length}):\n`;
      for (const f of result.staged_files) out += `  ✅ ${f}\n`;
    }
    if (result.modified_files.length > 0) {
      out += `\nModified files (${result.modified_files.length}):\n`;
      for (const f of result.modified_files) out += `  ✏️ ${f}\n`;
    }
    if (result.untracked_files.length > 0) {
      out += `\nUntracked files (${result.untracked_files.length}):\n`;
      for (const f of result.untracked_files) out += `  ❓ ${f}\n`;
    }
    if (
      result.staged_files.length === 0 &&
      result.modified_files.length === 0 &&
      result.untracked_files.length === 0
    ) {
      out += "\nWorking tree clean — no changes.";
    }
    return out.trimEnd();
  }

  formatGitDiff(result: GitDiffResult): string {
    if (!result.diff || result.diff.trim() === "") return "No changes.";
    return this.formatter.truncate(
      `📝 ${this.formatter.bold("Git Diff")}\n\n${this.formatter.codeBlock(result.diff, "diff")}`,
    );
  }

  formatGitCommit(result: GitCommitResult): string {
    return (
      `✅ ${this.formatter.bold("Committed")}\n\n` +
      `Hash: ${this.formatter.code(result.hash)}\n` +
      `Message: ${result.message}`
    );
  }

  formatHistory(entries: HistoryEntry[]): string {
    if (!entries || entries.length === 0) return "No conversation history.";
    let out = `📜 ${this.formatter.bold("Recent Conversation")} (${entries.length})\n\n`;
    for (const e of entries) {
      const role = e.role === "user" ? "👤" : "🤖";
      const text = e.text.length > 100 ? e.text.slice(0, 100) + "…" : e.text;
      out += `${role} ${text}\n\n`;
    }
    return this.formatter.truncate(out.trimEnd());
  }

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
    if (specs.length === 0) return "No specs found.";
    let out = `📋 ${this.formatter.bold("Specs")} (${specs.length})\n\n`;
    for (const s of specs) {
      // SpecSummary serializes feature_name/spec_type (snake_case unit
      // enums) — the old s.name/s.type reads rendered blank labels.
      out += `• ${this.formatter.bold(s.feature_name)}\n`;
      out += `  Workflow: ${s.workflow}\n`;
      out += `  Type: ${s.spec_type}\n`;
      if (s.task_progress) {
        out += `  Progress: ${s.task_progress.completed}/${s.task_progress.total} done (${s.task_progress.in_progress} in progress)\n`;
      }
      out += "\n";
    }
    return this.formatter.truncate(out.trimEnd());
  }

  formatSpecShow(spec: SpecSummaryPayload): string {
    let out = `📋 ${this.formatter.bold(`Spec: ${spec.feature_name}`)}\n\n`;
    out += `Workflow: ${spec.workflow}\n`;
    out += `Phase: ${spec.phase}\n`;
    if (spec.task_progress) {
      out += `Tasks: ${spec.task_progress.completed}/${spec.task_progress.total} completed\n`;
    }
    return this.formatter.truncate(out.trimEnd());
  }

  formatSpecStatus(name: string, progress: SpecTaskProgress): string {
    return (
      `📊 ${this.formatter.bold(`Spec Status: ${name}`)}\n\n` +
      `Total: ${progress.total}\n` +
      `✅ Completed: ${progress.completed}\n` +
      `🔄 In progress: ${progress.in_progress}`
    );
  }

  formatSpecRun(result: SpecRunResult): string {
    if (result.status === "all_complete") {
      return `🚀 ${this.formatter.bold("Spec Execution")}\n\n${result.message}`;
    }
    return `🚀 ${this.formatter.bold("Next Task")}\n\nTask ID: ${this.formatter.code(result.task_id)}${`\n\n${result.task_description}`}`;
  }

  formatError(title: string, detail?: string): string {
    return `❌ ${this.formatter.bold(title)}${detail ? `\n${detail}` : ""}`;
  }

  formatHelp(
    registry: Record<string, CommandDefinition> = CANONICAL_COMMAND_REGISTRY,
  ): string {
    const groups: Record<string, string[]> = {
      "💬 Conversation": [
        "/compact",
        "/think",
        "/model",
        "/history",
        "/search",
        "/export",
        "/abort",
      ],
      "📂 Projects & Git": [
        "/projects",
        "/home",
        "/back",
        "/git",
        "/diff",
        "/commit",
      ],
      "🔧 Tools & Extensions": [
        "/tools",
        "/health",
        "/mcp",
        "/skills",
        "/plugins",
        "/find",
      ],

      "⚙️ Automation": [
        "/task",
        "/tasks",
        "/cron",
        "/wake",
        "/memory",
        "/spec",
        "/team",
      ],
      "🔌 Session": [
        "/help",
        "/status",
        "/start",
        "/clear",
        "/quit",
        "/shutdown",
        "/rate",
      ],
    };

    let out = `📖 ${this.formatter.bold("Available Commands")}\n\n`;
    for (const [group, cmds] of Object.entries(groups)) {
      out += `${this.formatter.bold(group)}\n`;
      for (const cmd of cmds) {
        const def = registry[cmd];
        if (def) {
          out += `  ${this.formatter.code(cmd)} — ${def.usage ?? def.description}\n`;
        }
      }
      out += "\n";
    }

    const grouped = new Set(Object.values(groups).flat());
    const ungrouped = Object.entries(registry).filter(
      ([cmd]) => !grouped.has(cmd),
    );
    if (ungrouped.length > 0) {
      for (const [cmd, def] of ungrouped) {
        out += `  ${this.formatter.code(cmd)} — ${def.usage ?? def.description}\n`;
      }
    }
    return out.trimEnd();
  }

  formatStatus(
    daemonInfo?: DaemonInfo | null,
    metrics?: DaemonMetrics,
    extra?: Record<string, string>,
  ): string {
    const isConn = this.client.connected ?? true;
    const connected = isConn ? "🟢 Connected" : "🔴 Disconnected";
    let out = `⛵ ${this.formatter.bold("Kervan Gateway Status")}\n\n`;
    out += `Daemon connection: ${connected}\n`;
    if (daemonInfo) {
      out += `Daemon PID: ${daemonInfo.pid}\n`;
      out += `Session: ${daemonInfo.session_id}\n`;
      out += `CWD: ${daemonInfo.cwd}\n`;
    }
    if (metrics) {
      out += `Reconnects: ${metrics.reconnectCount}\n`;
      out += `Last connect: ${metrics.lastConnectAt?.toISOString() ?? "never"}\n`;
    }
    if (extra) {
      for (const [k, v] of Object.entries(extra)) {
        out += `${k}: ${v}\n`;
      }
    }
    return out.trimEnd();
  }

  // ── Command Handlers ────────────────────────────────────────────────────────

  async handleCompact(): Promise<string> {
    const result = await this.client.request<CompactResult>("compact");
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
    const result = await this.client.request<{ model: string }>("switchModel", {
      model: trimmed,
    });
    return `✅ ${this.formatter.bold("Switched to model:")} ${result.model ?? trimmed}`;
  }

  async handleHistory(args = ""): Promise<string> {
    const count = parseInt(args.trim(), 10) || 10;
    const result = await this.client.request<{ messages: HistoryEntry[] }>(
      "talkTail",
      { count },
    );
    const messages = result.messages ?? [];
    return this.formatHistory(messages);
  }

  async handleClear(): Promise<string> {
    const res = await this.client.request<{
      cleared: boolean;
      messages_removed: number;
    }>("clearSession");
    return `🗑️ ${this.formatter.bold("Session Cleared")}\n\nRemoved ${res.messages_removed ?? 0} messages.`;
  }

  async handleExport(outputPath?: string): Promise<string> {
    const params = outputPath ? { output_path: outputPath } : {};
    const result = await this.client.request<ExportResult>("export", params);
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
    const result = await this.client.request<{
      results: SearchResult[];
      count: number;
    }>("searchHistory", { query: q });
    return formatSearchResultsShared(result.results ?? [], q, {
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
    const res = await this.client.request<{ tools: ToolInfo[] } | ToolInfo[]>(
      "listTools",
    );
    const tools = Array.isArray(res) ? res : (res?.tools ?? []);
    return this.formatTools(tools);
  }

  async handleHealth(args = ""): Promise<string> {
    const data = await this.client.request<ToolHealthData>("toolHealth", {});
    return formatToolHealth(data, { verbose: args.trim() === "all" });
  }

  async handleSkills(): Promise<string> {
    const res = await this.client.request<
      { skills: SkillInfo[] } | SkillInfo[]
    >("listSkills");
    const skills = Array.isArray(res) ? res : (res?.skills ?? []);
    return this.formatSkills(skills);
  }

  async handleMcp(args = ""): Promise<string> {
    const parts = args.trim().split(/\s+/).filter(Boolean);
    if (parts[0]?.toLowerCase() === "refresh") {
      const server = parts[1];
      const res = await this.client.request<{
        refreshed: string[];
        error_count: number;
      }>("mcpRefresh", server ? { server } : {});
      return `🔄 ${this.formatter.bold("MCP Refreshed")}\n\nServers: ${res.refreshed?.join(", ") || "none"}\nErrors: ${res.error_count ?? 0}`;
    }
    const result = await this.client.request<McpServerList>("listMcpServers");
    return formatMcpServers(result);
  }

  async handlePlugins(): Promise<string> {
    const res = await this.client.request<
      { plugins: PluginInfo[] } | PluginInfo[]
    >("listPlugins");
    const plugins = Array.isArray(res) ? res : (res?.plugins ?? []);
    return this.formatPlugins(plugins);
  }

  async handleGit(): Promise<string> {
    const result = await this.client.request<GitStatusResult>("gitStatus");
    return this.formatGitStatus(result);
  }

  async handleDiff(): Promise<string> {
    const result = await this.client.request<GitDiffResult>("gitDiff");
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
    const result = await this.client.request<GitCommitResult>("gitCommit", {
      message: msg,
    });
    return this.formatGitCommit(result);
  }

  async handleAbort(control?: {
    request: (method: string, params?: unknown) => Promise<any>;
  }): Promise<string> {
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
    const parts = args.trim().split(/\s+/).filter(Boolean);
    const sub = parts[0]?.toLowerCase();

    switch (sub) {
      case "list": {
        const result = await this.client.request<SpecListResult>("specList");
        const specs = result?.specs ?? [];
        return this.formatSpecList(specs);
      }
      case "new": {
        const name = parts[1];
        if (!name) {
          return this.formatError(
            "Missing argument",
            `Usage: ${this.formatter.code("/spec new <name> [design] [bugfix]")}`,
          );
        }
        const params: Record<string, string> = { feature_name: name };
        if (parts.slice(1).includes("design")) params.workflow = "design";
        if (parts.slice(1).includes("bugfix")) params.spec_type = "bugfix";
        const result = await this.client.request<SpecNewResult>(
          "specNew",
          params,
        );
        return `✅ ${this.formatter.bold("Spec Created")}\n\nName: ${result.feature_name}\nWorkflow: ${result.config?.workflow}\nPhase: ${result.config?.phase}`;
      }
      case "edit": {
        const name = parts[1];
        if (!name) {
          return this.formatError(
            "Missing argument",
            `Usage: ${this.formatter.code("/spec edit <name> [requirements|design|tasks]")}`,
          );
        }
        const phase = parts[2] || "requirements";
        const result = await this.client.request<{ content?: string }>(
          "specEdit",
          { feature_name: name, phase },
        );
        const content = result?.content ?? "";
        return content.trim()
          ? this.formatter.truncate(content)
          : `No content for ${this.formatter.code(name)} (phase: ${phase}).`;
      }
      case "show": {
        const name = parts[1];
        if (!name) {
          return this.formatError(
            "Missing argument",
            `Usage: ${this.formatter.code("/spec show <name>")}`,
          );
        }
        const result = await this.client.request<SpecShowResult>("specShow", {
          feature_name: name,
        });
        return this.formatSpecShow(result);
      }
      case "status": {
        const name = parts[1];
        if (!name) {
          return this.formatError(
            "Missing argument",
            `Usage: ${this.formatter.code("/spec status <name>")}`,
          );
        }
        const result = await this.client.request<SpecStatusResult>(
          "specStatus",
          { feature_name: name },
        );
        return this.formatSpecStatus(name, result);
      }
      case "run": {
        const name = parts[1];
        if (!name) {
          return this.formatError(
            "Missing argument",
            `Usage: ${this.formatter.code("/spec run <name> [task_id]")}`,
          );
        }
        const taskId = parts[2];
        const params: Record<string, string> = { feature_name: name };
        if (taskId) params.task_id = taskId;
        const result = await this.client.request<SpecRunResult>(
          "specRun",
          params,
        );
        return this.formatSpecRun(result);
      }
      default:
        return (
          `📋 ${this.formatter.bold("Spec Commands")}\n\n` +
          `• ${this.formatter.code("/spec list")} — list all specs\n` +
          `• ${this.formatter.code("/spec new <name> [design] [bugfix]")} — create a new spec\n` +
          `• ${this.formatter.code("/spec show <name>")} — view spec summary\n` +
          `• ${this.formatter.code("/spec status <name>")} — task progress counts\n` +
          `• ${this.formatter.code("/spec run <name> [task_id]")} — show next pending task\n` +
          `• ${this.formatter.code("/spec edit <name> [phase]")} — view phase doc content`
        );
    }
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
      try {
        const report = await this.client.request<any>("catalogFreshness", {
          urn_or_path: target,
        });
        const statusStr =
          typeof report.status === "object"
            ? report.status.status
            : report.status;
        const icon =
          statusStr === "fresh"
            ? "🟢"
            : statusStr === "expired"
              ? "🟡"
              : statusStr === "missing"
                ? "⚪"
                : "🔴";
        let out = `${icon} ${this.formatter.bold("Catalog Freshness")}: ${this.formatter.code(target)}\n\n`;
        out += `• Status: ${this.formatter.bold(String(statusStr).toUpperCase())}\n`;
        if (report.message) out += `• Details: ${report.message}\n`;
        if (report.checked_at) out += `• Checked: ${report.checked_at}\n`;
        return out;
      } catch (err: any) {
        return this.formatError(
          "Freshness check failed",
          err?.message || String(err),
        );
      }
    }

    if (subcmd === "get" || subcmd === "inspect") {
      const target = parts[1];
      if (!target) {
        return "Usage: /catalog inspect <urn_or_path>";
      }
      try {
        const entry = await this.client.request<any>("catalogGet", {
          urn_or_path: target,
        });
        let out = `📋 ${this.formatter.bold("Catalog Entry")}: ${entry.name}\n\n`;
        out += `• URN: ${this.formatter.code(entry.urn)}\n`;
        out += `• Category: ${entry.category}\n`;
        out += `• Path: ${entry.relative_path}\n`;
        out += `• Size: ${entry.size_bytes} bytes\n`;
        if (entry.provenance?.project_slug) {
          out += `• Project: ${entry.provenance.project_slug}\n`;
        }
        if (entry.provenance?.generator_model) {
          out += `• Model: ${entry.provenance.generator_model}\n`;
        }
        return out;
      } catch (err: any) {
        return this.formatError(
          "Catalog inspect failed",
          err?.message || String(err),
        );
      }
    }

    if (subcmd === "history") {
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
        return "Usage: /catalog history <urn_or_path> [--at <spec>]";
      }

      try {
        const result = await this.client.request<CatalogHistoryResult>(
          "catalogHistory",
          {
            urn_or_path: target,
            at,
            limit: 25,
          },
        );

        if (!result.events || result.events.length === 0) {
          return `📜 No historical events recorded for ${this.formatter.code(target)}.`;
        }

        let out = `📜 ${this.formatter.bold("Catalog History")}: ${this.formatter.code(result.urn)} (${result.count} events)\n\n`;
        for (const ev of result.events) {
          out += `• ${this.formatter.bold(`[seq ${ev.seq}]`)} ${ev.event_type} (${ev.recorded_at})\n`;
          out += `  ${ev.summary}`;
          if (ev.causation_id) {
            out += ` [cause: ${ev.causation_id}]`;
          }
          out += "\n";
        }
        return this.formatter.truncate(out.trimEnd());
      } catch (err: any) {
        return this.formatError(
          "Catalog history failed",
          err?.message || String(err),
        );
      }
    }

    if (subcmd === "why") {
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
        return "Usage: /catalog why <urn_or_path> [--at <spec>]";
      }

      try {
        const result = await this.client.request<CatalogWhyResult>(
          "catalogWhy",
          {
            urn_or_path: target,
            at,
          },
        );

        const icon = result.is_stale ? "🔴" : "🟢";
        const statusText = result.is_stale ? "STALE" : "FRESH";
        let out = `${icon} ${this.formatter.bold("Causality & Staleness Explanation")}: ${this.formatter.code(result.target_urn)}\n\n`;
        out += `• Status: ${this.formatter.bold(statusText)}\n`;

        if (result.root_cause) {
          let rootDetails = result.root_cause;
          if (result.root_seq != null) {
            rootDetails += ` (at seq ${result.root_seq})`;
          }
          if (result.root_causation_id) {
            rootDetails += ` [causation: ${result.root_causation_id}]`;
          }
          out += `• Root Cause: ${rootDetails}\n`;
        }

        if (result.chain && result.chain.length > 0) {
          out += `• Causal Invalidation Chain:\n`;
          for (const step of result.chain) {
            const seqTag = step.seq != null ? `[seq ${step.seq}] ` : "";
            out += `  ↳ ${seqTag}${step.relation} -> ${this.formatter.code(step.node)}: ${step.description}`;
            if (step.causation_id) {
              out += ` (cause: ${step.causation_id})`;
            }
            out += "\n";
          }
        }

        if (result.notes && result.notes.length > 0) {
          for (const note of result.notes) {
            out += `• Note: ${note}\n`;
          }
        }

        return this.formatter.truncate(out.trimEnd());
      } catch (err: any) {
        return this.formatError(
          "Causality analysis failed",
          err?.message || String(err),
        );
      }
    }

    return handleGatewayCatalog(
      args,
      this.client,
      this.formatter,
      this.formatError.bind(this),
    );
  }

  async handleShutdown(): Promise<string> {
    await this.client.request("shutdown");
    return "🛑 Daemon shutdown requested.";
  }

  async handleSession(args: string = ""): Promise<string> {
    const trimmed = args.trim().toLowerCase();
    if (trimmed === "list") {
      try {
        const res = await this.client.request<
          { projects: ProjectInfo[] } | ProjectInfo[]
        >("projectsList");
        const projects = Array.isArray(res) ? res : (res?.projects ?? []);
        if (projects.length === 0) {
          return "No active sessions found.";
        }
        let out = `📋 ${this.formatter.bold("Active Sessions")} (${projects.length})\n\n`;
        for (const p of projects) {
          const isCurrent =
            p.session_id === this.currentSessionId ||
            p.id === this.currentSessionId;
          const mark = isCurrent ? "▶ " : "• ";
          const name = p.name || p.id;
          out += `${mark}${this.formatter.bold(name)}`;
          if (p.session_id) {
            out += ` (${this.formatter.code(p.session_id)})`;
          }
          out += "\n";
          if (p.cwd || p.path) {
            out += `  Path: ${this.formatter.code(p.cwd ?? p.path ?? "")}\n`;
          }
          if (p.last_accessed) {
            out += `  Last Active: ${p.last_accessed}\n`;
          }
        }
        out += `\nUse ${this.formatter.code("/project focus <id|idx>")} to switch sessions.`;
        return out;
      } catch (err: any) {
        return this.formatError(
          "Failed to list sessions",
          err?.message || String(err),
        );
      }
    }

    try {
      const info = await this.client.request<any>("session.info", {});
      let out = `🔧 ${this.formatter.bold("Session Info")}\n\n`;
      out += `• ${this.formatter.bold("ID")}: ${this.formatter.code(info.session_id ?? this.currentSessionId ?? "?")}\n`;
      if (info.cwd) {
        out += `• ${this.formatter.bold("Working Dir")}: ${this.formatter.code(info.cwd)}\n`;
      }
      if (info.model) {
        out += `• ${this.formatter.bold("Model")}: ${this.formatter.code(info.model)}\n`;
      }
      if (info.message_count !== undefined) {
        out += `• ${this.formatter.bold("Turns")}: ${info.message_count}\n`;
      }
      if (info.client_count !== undefined) {
        out += `• ${this.formatter.bold("Active Clients")}: ${info.client_count}\n`;
      }
      if (info.created_at) {
        out += `• ${this.formatter.bold("Created At")}: ${info.created_at}\n`;
      }
      out += `\nUse ${this.formatter.code("/session list")} to list all sessions.`;
      return out;
    } catch (err: any) {
      return this.formatError(
        "Failed to fetch session info",
        err?.message || String(err),
      );
    }
  }

  async handleConfig(args: string = ""): Promise<string> {
    const trimmed = args.trim();
    const parts = trimmed.split(/\s+/);
    const sub = parts[0]?.toLowerCase();

    if (sub === "reload") {
      try {
        const res = await this.client.request<any>("config.reload", {});
        if (res && typeof res.success === "boolean" && !res.success) {
          return this.formatError(
            "Failed to reload configuration",
            "daemon reported an unsuccessful reload",
          );
        }
        let out = `✓ ${this.formatter.bold("Configuration reloaded successfully")}`;
        if (
          Array.isArray(res?.non_reloadable_ignored) &&
          res.non_reloadable_ignored.length > 0
        ) {
          out += `\n\n⚠ Ignored (requires daemon restart):\n`;
          for (const item of res.non_reloadable_ignored) {
            out += `  • ${this.formatter.code(item)}\n`;
          }
        }
        return out.trim();
      } catch (err: any) {
        return this.formatError(
          "Failed to reload configuration",
          err?.message || String(err),
        );
      }
    }

    if (sub === "show" || sub === "" || sub === "info") {
      try {
        const cfg = await this.client.request<any>("config.show", {});
        let out = `⚙️ ${this.formatter.bold("Configuration Overview")}\n\n`;
        if (cfg?.model) {
          out += `• ${this.formatter.bold("Model")}: ${this.formatter.code(cfg.model)}\n`;
        }
        if (cfg?.primary_profile) {
          out += `• ${this.formatter.bold("Profile")}: ${this.formatter.code(cfg.primary_profile)}\n`;
        }
        if (cfg?.mesh) {
          out += `• ${this.formatter.bold("Mesh Enabled")}: ${cfg.mesh.enabled ? "yes" : "no"}\n`;
        }
        out += `\nUse ${this.formatter.code("/config reload")} to reload configuration from disk.`;
        return out;
      } catch (err: any) {
        return this.formatError(
          "Failed to read configuration",
          err?.message || String(err),
        );
      }
    }

    return `Usage: ${this.formatter.code("/config [reload|show]")}`;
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
    const parts = args.trim().split(/\s+/).filter(Boolean);
    const sub = parts[0]?.toLowerCase();
    try {
      if (sub === "list" || !sub) {
        const res = await this.client.request<TrustListResult>(
          "trust.list",
          {},
        );
        const enabled = Boolean(res.enabled);
        const workspaces: TrustWorkspace[] = Array.isArray(res.workspaces)
          ? res.workspaces
          : [];
        let out = `🛡 ${this.formatter.bold("Workspace Trust")}\n\n`;
        out += `• ${this.formatter.bold("Gate")}: ${
          enabled ? "enforced" : "shadow (enabled=false)"
        }\n`;
        if (workspaces.length === 0) {
          out += `\nNo trusted workspaces. Add one on the host:\n`;
          out += `${this.formatter.code("kervan trust add <path> [--scope full]")}\n`;
          return out;
        }
        out += "\n";
        for (const ws of workspaces) {
          const shaPrefix = String(ws.path_sha256 || "").slice(0, 12);
          out += `• ${this.formatter.code(ws.canonical_path)}\n`;
          out += `  scope=${this.formatter.code(ws.scope)} via=${this.formatter.code(ws.via)} sha256=${this.formatter.code(shaPrefix + "…")}\n`;
        }
        return out;
      }

      if (sub === "add") {
        // /trust add <path> [--scope full|read-only]
        const rest = parts.slice(1);
        const scopeFlagIdx = rest.findIndex(
          (t) =>
            t === "--scope" ||
            t === "--scope=full" ||
            t === "--scope=read-only",
        );
        let scope: "full" | "read-only" | undefined;
        let pathParts = rest;
        if (scopeFlagIdx >= 0) {
          const flag = rest[scopeFlagIdx];
          if (flag.includes("=")) {
            scope = flag.split("=")[1] as "full" | "read-only";
            pathParts = rest.filter((_, i) => i !== scopeFlagIdx);
          } else {
            const value = rest[scopeFlagIdx + 1];
            // A dangling `--scope` must not silently fall back to the
            // default: an operator typing an incomplete command gets the
            // usage line, not an unintended (narrower) grant.
            if (!value || value.startsWith("--")) {
              return `Usage: ${this.formatter.code("/trust add <path> [--scope full|read-only]")}`;
            }
            scope = value as "full" | "read-only";
            pathParts = rest.filter(
              (_, i) => i !== scopeFlagIdx && i !== scopeFlagIdx + 1,
            );
          }
          if (scope !== "full" && scope !== "read-only") {
            return `Invalid scope ${this.formatter.code(String(scope))}: use ${this.formatter.code("full")} or ${this.formatter.code("read-only")}`;
          }
        }
        const path = pathParts.join(" ");
        if (!path) {
          return `Usage: ${this.formatter.code("/trust add <path> [--scope full|read-only]")}`;
        }
        const res = await this.client.request<any>("trust.add", {
          path,
          ...(scope ? { scope } : {}),
          via: "gateway",
        });
        const entry = res?.entry;
        return [
          `✓ ${this.formatter.bold("Workspace trusted")}`,
          entry ? `  path: ${this.formatter.code(entry.canonical_path)}` : "",
          entry ? `  scope: ${this.formatter.code(entry.scope)}` : "",
          entry
            ? `  sha256: ${this.formatter.code(String(entry.path_sha256).slice(0, 12) + "…")}`
            : "",
          // The daemon flags a grant whose canonical path does not exist on
          // this host — surface it, a phantom entry can never match.
          res?.warning ? `  ⚠ ${res.warning}` : "",
          `  ${res?.hint || ""}`.trimEnd(),
        ]
          .filter(Boolean)
          .join("\n");
      }

      if (sub === "revoke") {
        const target = parts.slice(1).join(" ");
        if (!target) {
          return `Usage: ${this.formatter.code("/trust revoke <path|sha256>")}`;
        }
        const res = await this.client.request<any>("trust.revoke", { target });
        if (!res?.removed) {
          return `No matching trusted workspace for ${this.formatter.code(target)}.`;
        }
        return `✓ Trust revoked for ${this.formatter.code(res.removed.canonical_path)}`;
      }

      return `Usage: ${this.formatter.code("/trust list | add <path> [--scope full|read-only] | revoke <path|sha256>")}`;
    } catch (err: any) {
      return this.formatError(
        "Trust command failed",
        err?.message || String(err),
      );
    }
  }
}

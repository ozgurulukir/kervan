/**
 * Unified Gateway Command Bridge.
 *
 * Implements slash command dispatch, RPC execution via IpcClient, and
 * presentation formatting parameterized by ChannelFormatter.
 */

import type { ChannelFormatter } from "./formatters/index.js";
import { plainFormatter } from "./formatters/plain.js";
import type {
  BackgroundTaskPayload,
  CronJobPayload,
  CronListResult,
  MemoryAddResult,
  MemoryClearResult,
  SpecListResult,
  SpecNewResult,
  SpecRunResult,
  SpecShowResult,
  SpecStatusResult,
  SpecSummaryPayload,
  SpecTaskProgress,
  TaskListResult,
  TeamActionAck,
  TeamResultsResult,
  WakeListResult,
  WakeStatusResult,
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
import { teamProgressCounts } from "./types.js";
import {
  formatMcpServers,
  formatSearchResults as formatSearchResultsShared,
  formatToolHealth,
  type CatalogHistoryResult,
  type CatalogWhyResult,
  type McpServerList,
  type MemoryListResult,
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
    description: "Create or stop a background task",
    usage: "/task <description> | /task stop <id>",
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
    usage: "/spec list|new|show|status|run",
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
        return this.handleExport();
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
        return this.handleMcp();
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
    if (tasks.length === 0) return "No background tasks.";
    let out = `📋 ${this.formatter.bold("Background Tasks")} (${tasks.length})\n\n`;
    for (const t of tasks) {
      // BgTaskStatus is externally tagged on the wire: "Running" |
      // "Completed" | { Failed: msg } | "Aborted".
      const statusStr =
        typeof t.status === "string" ? t.status : `Failed: ${t.status.Failed}`;
      out += `• ${this.formatter.code(t.id)} [${statusStr}]: ${t.description}\n`;
    }
    return this.formatter.truncate(out.trimEnd());
  }

  formatCronList(crons: CronJobPayload[]): string {
    if (crons.length === 0) return "No cron jobs configured.";
    let out = `⏰ ${this.formatter.bold("Scheduled Cron Jobs")} (${crons.length})\n\n`;
    for (const c of crons) {
      const state = c.enabled ? "🟢 active" : "⏸️ paused";
      out += `• ${this.formatter.bold(c.name)} (${this.formatter.code(c.id)})\n`;
      out += `  Schedule: ${this.formatter.code(c.schedule)} [${state}]\n`;
      out += `  Prompt: ${c.prompt}\n`;
      if (c.last_run) out += `  Last run: ${c.last_run}\n`;
      out += "\n";
    }
    return this.formatter.truncate(out.trimEnd());
  }

  formatProjects(projects: ProjectInfo[], current?: string): string {
    if (projects.length === 0)
      return "No projects registered. Use /projects new <path> [desc] to register one.";
    let out = `📁 ${this.formatter.bold("Registered Projects")} (${projects.length})\n\n`;
    for (let i = 0; i < projects.length; i++) {
      const p = projects[i];
      const isCurrent =
        current &&
        (p.id === current ||
          p.cwd === current ||
          p.name === current ||
          p.session_id === current);
      const marker = isCurrent ? " ⭐ (active)" : "";
      const name = p.name ?? p.id;
      const targetPath = p.cwd ?? p.path ?? "";

      let statusBadge = "🟢 Idle";
      if (p.active_teams && p.active_teams.length > 0) {
        const teamIds = p.active_teams.map((t) => t.id).join(", ");
        statusBadge = `⏳ Active Team (${teamIds})`;
      }

      out += `${i + 1}. ${this.formatter.bold(name)} (${this.formatter.code(targetPath)}) — ${statusBadge}${marker}\n`;
      if (p.description) out += `   ${p.description}\n`;
    }
    out += `\nUse ${this.formatter.code("/project focus <id|index>")} to switch, or ${this.formatter.code("/project status <id|index>")} for details.`;
    return this.formatter.truncate(out.trimEnd());
  }

  formatProjectStatus(statusData: {
    project: ProjectInfo;
    active_teams?: ActiveTeamSummary[];
    recent_teams?: Array<{
      id: string;
      status: string;
      task: string;
      mode?: string;
      agent_count?: number;
    }>;
  }): string {
    const { project } = statusData;
    const active_teams = statusData.active_teams ?? [];
    const recent_teams = statusData.recent_teams ?? [];
    const name = project.name ?? project.id;
    let out = `📁 ${this.formatter.bold("Project Details")}: ${this.formatter.bold(name)}\n\n`;
    out += `ID: ${this.formatter.code(project.id)}\n`;
    if (project.cwd || project.path) {
      out += `Path: ${this.formatter.code(project.cwd ?? project.path ?? "")}\n`;
    }
    if (project.description) {
      out += `Description: ${project.description}\n`;
    }
    if (project.session_id) {
      out += `Session: ${this.formatter.code(project.session_id)}\n`;
    }
    if (project.last_accessed) {
      out += `Last Active: ${project.last_accessed}\n`;
    }

    out += `\n${this.formatter.bold("Active Teams")} (${active_teams.length}):\n`;
    if (active_teams.length === 0) {
      out += `• 🟢 Idle (no active background teams)\n`;
    } else {
      for (const t of active_teams) {
        out += `• [${this.formatter.code(t.id)}] (${t.mode}) — ${t.task} (${t.agent_count} agents)\n`;
      }
    }

    if (recent_teams.length > 0) {
      out += `\n${this.formatter.bold("Recent Teams")}:\n`;
      for (const t of recent_teams) {
        out += `• [${this.formatter.code(t.id)}] (${t.status}) — ${t.task}\n`;
      }
    }

    return this.formatter.truncate(out.trimEnd());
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
    const trimmed = args.trim();
    if (!trimmed) {
      return this.formatError(
        "Missing query",
        `Usage: ${this.formatter.code("/find <query> [--scope all|memory|deliverable|decision|incident] [--cross-project] [--limit N]")}`,
      );
    }

    let scope = "all";
    let meshScope: string | undefined = undefined;
    let crossProject = false;
    let limit = 5;

    const parts = trimmed.split(/\s+/);
    const queryParts: string[] = [];

    for (let i = 0; i < parts.length; i++) {
      const p = parts[i];
      if (p === "--scope" && i + 1 < parts.length) {
        scope = parts[++i];
      } else if (p.startsWith("--scope=")) {
        scope = p.slice("--scope=".length);
      } else if (p === "--mesh") {
        meshScope = "mesh";
      } else if (p.startsWith("--mesh=")) {
        meshScope = p.slice("--mesh=".length);
      } else if (p === "--cross-project" || p === "--fleet") {
        crossProject = true;
      } else if (p === "--limit" && i + 1 < parts.length) {
        const parsed = parseInt(parts[++i], 10);
        if (!isNaN(parsed)) limit = parsed;
      } else if (p.startsWith("--limit=")) {
        const parsed = parseInt(p.slice("--limit=".length), 10);
        if (!isNaN(parsed)) limit = parsed;
      } else {
        queryParts.push(p);
      }
    }

    const query = queryParts.join(" ").trim();
    if (!query) {
      return this.formatError(
        "Missing query",
        `Usage: ${this.formatter.code("/find <query>")}`,
      );
    }

    try {
      const res = await this.client.request<{
        count: number;
        results: Array<{
          kind: string;
          badge: string;
          title: string;
          project: string;
          reference: string;
          score: number;
          snippet: string;
          freshness_badge?: string;
          locality?:
            | "Local"
            | {
                Remote: {
                  node_urn: string;
                  node_alias: string;
                  owner_pubkey_hex: string;
                };
              };
        }>;
        summary?: string;
      }>("unifiedSearch", {
        query,
        scope,
        mesh_scope: meshScope,
        cross_project: crossProject,
        limit,
      });

      if (!res.results || res.results.length === 0) {
        return `No results found for "${query}" (scope: ${scope}).`;
      }

      if (res.summary) {
        return res.summary;
      }

      const lines = [
        `### Unified Search Results (${res.results.length} found)`,
      ];
      for (const hit of res.results) {
        const status = hit.freshness_badge ? ` ${hit.freshness_badge}` : "";
        let localityBadge = "";
        if (
          hit.locality &&
          typeof hit.locality === "object" &&
          "Remote" in hit.locality
        ) {
          const remote = (hit.locality as { Remote: { node_alias: string } })
            .Remote;
          localityBadge = ` [Node: ${remote.node_alias}]`;
        }
        lines.push(
          `- **${hit.badge}** ${hit.title}${localityBadge}${status} (Score: ${hit.score.toFixed(2)})\n  *Project*: \`${hit.project}\` | *Ref*: \`${hit.reference}\`\n  > ${hit.snippet}`,
        );
      }
      return lines.join("\n");
    } catch (err: any) {
      return this.formatError("Search failed", err.message || String(err));
    }
  }

  async handleMesh(args: string): Promise<string> {
    const trimmed = args.trim();
    const [subcommand, ...rest] = trimmed ? trimmed.split(/\s+/) : ["status"];
    const sub = (subcommand || "status").toLowerCase();

    try {
      switch (sub) {
        case "status": {
          const res = await this.client.request<{
            enabled: boolean;
            node_id: string;
            node_urn: string;
            alias: string;
            bind_addr: string;
            listen_port: number;
            active_peer_count: number;
            pending_consent_count: number;
            pinned_peer_count: number;
            discovery_enabled?: boolean;
            discovered_peer_count?: number;
            bridge_active_peer_count?: number;
            bridge_forwarded_event_count?: number;
            bridge_received_event_count?: number;
          }>("meshStatus", {});

          const lines = [
            `### Fleet Mesh Topology Status`,
            `- **Node Alias**: ${this.formatter.code(res.alias)}`,
            `- **Node URN**: ${this.formatter.code(res.node_urn)}`,
            `- **Listen Socket**: \`${res.bind_addr}:${res.listen_port}\``,
            `- **Active Peers**: ${res.active_peer_count} connected`,
            `- **Pinned Peers**: ${res.pinned_peer_count}`,
          ];
          if (res.pending_consent_count > 0) {
            lines.push(
              `- **Consent Gate**: ${res.pending_consent_count} pending approval`,
            );
          }
          if (res.discovery_enabled) {
            lines.push(
              `- **LAN Discovery**: ${res.discovered_peer_count ?? 0} discovered`,
            );
          }
          if (res.bridge_forwarded_event_count !== undefined) {
            lines.push(
              `- **Event Bus Bridge**: ${res.bridge_active_peer_count ?? 0} attached, ${res.bridge_forwarded_event_count} forwarded, ${res.bridge_received_event_count} received`,
            );
          }
          return lines.join("\n");
        }

        case "peers": {
          const res = await this.client.request<{
            peers: Array<{
              node_id: string;
              node_urn: string;
              alias: string;
              trust_tier: string;
              endpoints: string[];
              allowed_projects: string[];
              last_seen_at: number;
            }>;
          }>("meshPeers", {});

          const peers = Array.isArray(res) ? res : ((res as any)?.peers ?? []);
          if (peers.length === 0) {
            return "No mesh peers registered in mesh_peers.json.";
          }
          const lines = [`### Trusted Mesh Peers (${peers.length} peers)`];
          for (const peer of peers) {
            const projs = peer.allowed_projects.join(", ") || "*";
            lines.push(
              `- **${peer.alias}** [${peer.trust_tier.toUpperCase()}] (${this.formatter.code(peer.node_urn)})\n  *Endpoints*: ${peer.endpoints.join(", ") || "none"} | *Projects*: ${projs}`,
            );
          }
          return lines.join("\n");
        }

        case "scan": {
          const res = await this.client.request<{
            discovered: Array<{
              alias: string;
              node_id: string;
              node_urn: string;
              endpoint: string;
              capabilities: string[];
            }>;
          }>("meshScan", {});

          const discovered = Array.isArray(res)
            ? res
            : ((res as any)?.discovered ?? []);
          if (discovered.length === 0) {
            return "No active peers discovered on local subnet.";
          }
          const lines = [
            `### Discovered Mesh Candidates (${discovered.length} found)`,
          ];
          for (const p of discovered) {
            const ep =
              (p as any).endpoints?.join(", ") ||
              (p as any).endpoint ||
              "unknown";
            lines.push(
              `- **${p.alias}** @ \`${ep}\` (${this.formatter.code(p.node_urn)})`,
            );
          }
          return lines.join("\n");
        }

        case "pending": {
          const res = await this.client.request<{
            pending: Array<{
              candidate_peer: {
                alias: string;
                node_urn: string;
                node_id: string;
              };
              sas_code: string;
              remote_addr: string;
              created_at: number;
            }>;
          }>("meshPending", {});

          const pending = Array.isArray(res)
            ? res
            : ((res as any)?.pending ?? []);
          if (pending.length === 0) {
            return "No pending peers waiting at the Consent Gate.";
          }
          const lines = [`### Pending Consent Gate Authorizations`];
          for (const item of pending) {
            lines.push(
              `- **${item.candidate_peer.alias}** (Addr: \`${item.remote_addr}\`)\n  *SAS PIN*: \`${item.sas_code}\` | *Node ID*: \`${item.candidate_peer.node_id}\`\n  Approve: \`/mesh approve ${item.candidate_peer.node_id} [worker|director|admin]\``,
            );
          }
          return lines.join("\n");
        }

        case "pair": {
          const target = rest[0];
          if (!target) {
            return `Usage: /mesh pair <endpoint|alias>`;
          }

          let endpoint = target;
          if (!target.includes(":")) {
            let discovered: Array<{
              alias: string;
              node_id: string;
              node_urn: string;
              endpoint: string;
            }> = [];
            try {
              const scanRes = await this.client.request<{
                discovered?: Array<{
                  alias: string;
                  node_id: string;
                  node_urn: string;
                  endpoint: string;
                }>;
              }>("meshScan", { probe: false });
              discovered = Array.isArray(scanRes)
                ? (scanRes as any)
                : ((scanRes?.discovered as any) ?? []);
            } catch {
              // scan failed or empty
            }
            const match = discovered.find(
              (p) =>
                p.alias?.toLowerCase() === target.toLowerCase() ||
                p.node_id === target ||
                p.node_urn === target,
            );
            const candidateEp =
              (match as any)?.endpoints?.[0] || (match as any)?.endpoint;
            if (candidateEp) {
              endpoint = candidateEp;
            } else {
              return `Cannot resolve '${target}' to an endpoint. Peer was not found in mesh scan. Specify an endpoint directly (e.g. /mesh pair 192.0.2.50:7100).`;
            }
          }

          const res = await this.client.request<{
            status: string;
            peer?: {
              alias: string;
              node_urn: string;
              node_id: string;
              trust_tier: string;
            };
            candidate_peer?: {
              alias: string;
              node_urn: string;
              node_id: string;
            };
            sas_code?: string;
          }>("meshPair", { endpoint });

          if (res.status === "established" && res.peer) {
            return (
              `🤝 ${this.formatter.bold("Fleet Mesh Pairing Established!")}\n\n` +
              `- **Peer**: ${this.formatter.code(res.peer.alias)} (${this.formatter.code(res.peer.node_urn)})\n` +
              `- **Tier**: ${res.peer.trust_tier}\n` +
              `- **Node ID**: ${this.formatter.code(res.peer.node_id)}`
            );
          } else if (res.status === "pending_consent" && res.candidate_peer) {
            return (
              `🔒 ${this.formatter.bold("Mesh Pairing Quarantined at Consent Gate")}\n\n` +
              `- **Candidate**: ${this.formatter.code(res.candidate_peer.alias)} (${this.formatter.code(res.candidate_peer.node_urn)})\n` +
              `- **Node ID**: ${this.formatter.code(res.candidate_peer.node_id)}\n` +
              `- **SAS PIN**: ${this.formatter.code(res.sas_code ?? "N/A")}\n\n` +
              `Approve with: \`/mesh approve ${res.candidate_peer.node_id} [worker|director|admin]\`\n` +
              `Reject with: \`/mesh reject ${res.candidate_peer.node_id}\``
            );
          }
          return `Pairing outcome: ${JSON.stringify(res)}`;
        }

        case "approve": {
          const targetId = rest[0];
          const tier = rest[1] || "worker";
          if (!targetId) {
            return `Usage: /mesh approve <node_id|alias> [tier]`;
          }
          await this.client.request("meshApproveConsent", {
            node_id: targetId,
            tier,
          });
          return `Approved and pinned peer '${targetId}' with tier '${tier}'.`;
        }

        case "reject": {
          const targetId = rest[0];
          if (!targetId) {
            return `Usage: /mesh reject <node_id|alias>`;
          }
          await this.client.request("meshRejectConsent", { node_id: targetId });
          return `Rejected peer '${targetId}'.`;
        }

        case "block": {
          const targetId = rest[0];
          if (!targetId) {
            return `Usage: /mesh block <node_id|alias>`;
          }
          await this.client.request("meshBlock", { identifier: targetId });
          return `Blocked peer '${targetId}'.`;
        }

        case "unblock": {
          const targetId = rest[0];
          const tier = rest[1] || "worker";
          if (!targetId) {
            return `Usage: /mesh unblock <node_id|alias> [tier]`;
          }
          await this.client.request("meshUnblock", {
            identifier: targetId,
            tier,
          });
          return `Unblocked peer '${targetId}' with tier '${tier}'.`;
        }

        default:
          return `Usage: /mesh [status|peers|scan|pending|pair <endpoint|alias>|approve <id>|reject <id>|block <id>|unblock <id>]`;
      }
    } catch (err: any) {
      return this.formatError(
        "Mesh command failed",
        err.message || String(err),
      );
    }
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
    const trimmed = args.trim();
    const parts = trimmed.split(/\s+/).filter(Boolean);
    const sub = parts[0]?.toLowerCase() || "list";

    if (sub === "list" || parts.length === 0) {
      const res = await this.client.request<
        { projects: ProjectInfo[] } | ProjectInfo[]
      >("projectsList");
      const projects = Array.isArray(res) ? res : (res?.projects ?? []);
      return this.formatProjects(projects, this.currentSessionId);
    }

    if (sub === "status") {
      let target = parts.slice(1).join(" ").trim();
      if (!target) {
        target =
          this.lastProjectId ||
          (this.currentSessionId !== "home" ? this.currentSessionId : "");
      }
      if (!target) {
        return this.formatError(
          "Missing target project",
          `Usage: ${this.formatter.code("/project status <id|index>")}`,
        );
      }
      try {
        const res = await this.client.request<{
          project: ProjectInfo;
          active_teams?: ActiveTeamSummary[];
          recent_teams?: any[];
        }>("projectsStatus", { id_prefix: target });
        return this.formatProjectStatus(res);
      } catch (err: any) {
        return this.formatError("Failed to fetch project status", String(err));
      }
    }

    if (sub === "focus") {
      const target = parts.slice(1).join(" ").trim();
      if (!target) {
        return this.formatError(
          "Missing target project",
          `Usage: ${this.formatter.code("/project focus <id|index>")}`,
        );
      }
      if (this.currentSessionId !== "home") {
        this.lastProjectSession = this.currentSessionId;
      }
      const res = await this.client.request<{
        project?: {
          id: string;
          name?: string;
          description?: string;
          cwd?: string;
        };
        project_id?: string;
        session_id: string;
      }>("projectsSwitch", { id_prefix: target });
      const resolvedProjId = res.project?.id ?? res.project_id ?? target;
      this.lastProjectId = resolvedProjId;
      this.lastProjectSession = res.session_id;
      this.currentSessionId = res.session_id;
      return `📁 ${this.formatter.bold("Switched Project")}\n\nProject ID: ${this.formatter.code(resolvedProjId)}\nSession: ${this.formatter.code(res.session_id)}`;
    }

    if (sub === "new") {
      const cwd = parts[1];
      if (!cwd) {
        return this.formatError(
          "Missing path",
          `Usage: ${this.formatter.code("/projects new <path> [description]")}`,
        );
      }
      const desc = parts.slice(2).join(" ") || undefined;
      if (this.currentSessionId !== "home") {
        this.lastProjectSession = this.currentSessionId;
      }
      const res = await this.client.request<{
        project_id: string;
        session_id: string;
      }>("projectsNew", { cwd, description: desc });
      this.lastProjectId = res.project_id;
      this.lastProjectSession = res.session_id;
      this.currentSessionId = res.session_id;
      return `📁 ${this.formatter.bold("Project Created & Switched")}\n\nProject ID: ${this.formatter.code(res.project_id)}\nSession: ${this.formatter.code(res.session_id)}`;
    }

    if (sub === "desc") {
      const idPrefix = parts[1];
      const desc = parts.slice(2).join(" ");
      if (!idPrefix || !desc) {
        return this.formatError(
          "Missing arguments",
          `Usage: ${this.formatter.code("/projects desc <id> <description>")}`,
        );
      }
      await this.client.request("projectsUpdateDesc", {
        id_prefix: idPrefix,
        description: desc,
      });
      return `📁 ${this.formatter.bold("Description Updated")}\n\nProject ${this.formatter.code(idPrefix)} updated.`;
    }

    // Otherwise treat as direct switch prefix
    if (this.currentSessionId !== "home") {
      this.lastProjectSession = this.currentSessionId;
    }
    const res = await this.client.request<{
      project?: { id: string };
      project_id?: string;
      session_id: string;
    }>("projectsSwitch", { id_prefix: parts[0] });
    const resolvedProjId = res.project?.id ?? res.project_id ?? parts[0];
    this.lastProjectId = resolvedProjId;
    this.lastProjectSession = res.session_id;
    this.currentSessionId = res.session_id;
    return `📁 ${this.formatter.bold("Switched Project")}\n\nProject ID: ${this.formatter.code(resolvedProjId)}\nSession: ${this.formatter.code(res.session_id)}`;
  }

  async handleHome(): Promise<string> {
    if (this.currentSessionId === "home") {
      return `🏠 ${this.formatter.bold("Already at Home HQ")}\n\nYou are in the central orchestrator session.`;
    }
    this.lastProjectSession = this.currentSessionId;
    await this.client.request("projectsSwitch", { id_prefix: "home" });
    this.currentSessionId = "home";
    const returnTarget =
      this.lastProjectId ?? this.lastProjectSession ?? "previous project";
    return `🏠 ${this.formatter.bold("Switched to Home HQ")}\n\nSession: ${this.formatter.code("home")}\nUse ${this.formatter.code("/back")} to return to ${this.formatter.code(returnTarget)}.`;
  }

  async handleBack(): Promise<string> {
    const target = this.lastProjectId ?? this.lastProjectSession;
    if (!target || target === "home") {
      return this.formatError(
        "No previous project session",
        `Use ${this.formatter.code("/projects list")} to view and select a project.`,
      );
    }
    const res = await this.client.request<{
      project?: { id: string };
      project_id?: string;
      session_id: string;
    }>("projectsSwitch", { id_prefix: target });
    const resolvedProjId = res.project?.id ?? res.project_id ?? target;
    this.lastProjectSession = this.currentSessionId;
    this.lastProjectId = resolvedProjId;
    this.currentSessionId = res.session_id ?? target;
    return `🔙 ${this.formatter.bold("Switched Back")}\n\nSession: ${this.formatter.code(this.currentSessionId)}`;
  }

  async handleTask(args: string): Promise<string> {
    const trimmed = args.trim();
    if (!trimmed) {
      return this.formatError(
        "Missing argument",
        `Usage: ${this.formatter.code("/task <description> | /task stop <id>")}`,
      );
    }
    const tokens = trimmed.split(/\s+/);
    if (tokens[0].toLowerCase() === "stop" && tokens.length <= 2) {
      if (tokens.length === 1) {
        return this.formatError(
          "Missing argument",
          `Usage: ${this.formatter.code("/task stop <task-id>")}`,
        );
      }
      return this.handleTaskStop(tokens[1]);
    }
    const result = await this.client.request<{ task_id: string }>(
      "taskCreate",
      {
        description: trimmed,
        prompt: trimmed,
      },
    );
    return `🚀 ${this.formatter.bold("Task Created")}\n\nID: ${this.formatter.code(result.task_id)}`;
  }

  async handleTasks(): Promise<string> {
    const res = await this.client.request<TaskListResult>("taskList");
    const tasks = res?.tasks ?? [];
    return this.formatTasks(tasks);
  }

  async handleTaskStop(taskId: string): Promise<string> {
    const id = taskId.trim();
    if (!id) {
      return this.formatError(
        "Missing argument",
        `Usage: ${this.formatter.code("/task_stop <id>")}`,
      );
    }
    const result = await this.client.request<{ stopped: boolean }>("taskStop", {
      task_id: id,
    });
    return result?.stopped
      ? `⏹️ ${this.formatter.bold("Task Stopped")}\n\nID: ${this.formatter.code(id)}`
      : `⚠️ Task ${id} was not running or not found.`;
  }

  async handleCron(args = ""): Promise<string> {
    const parts = args.trim().split(/\s+/).filter(Boolean);
    const sub = parts[0]?.toLowerCase();

    if (!sub || sub === "list") {
      // Wire shape is { jobs, count } (scm_cron_list) — the old `crons`
      // read here made gateway /cron list always render "No cron jobs
      // configured."
      const res = await this.client.request<CronListResult>("cronList");
      const crons = res?.jobs ?? [];
      return this.formatCronList(crons);
    }

    if (sub === "remove" || sub === "rm") {
      const id = parts[1];
      if (!id) {
        return this.formatError(
          "Missing job ID",
          `Usage: ${this.formatter.code("/cron remove <id>")}`,
        );
      }
      const res = await this.client.request<{ removed: boolean }>(
        "cronRemove",
        {
          id,
        },
      );
      return res?.removed
        ? `🗑️ ${this.formatter.bold("Cron Job Removed")}\n\nID: ${id}`
        : `⚠️ Cron job ${id} not found.`;
    }

    if (sub === "toggle") {
      const id = parts[1];
      if (!id) {
        return this.formatError(
          "Missing job ID",
          `Usage: ${this.formatter.code("/cron toggle <id>")}`,
        );
      }
      const res = await this.client.request<{
        id: string;
        enabled: boolean;
      }>("cronToggle", { id });
      const state = res.enabled ? "enabled" : "paused";
      return `⏰ ${this.formatter.bold("Cron Job Toggled")}\n\nID: ${id} is now ${state}.`;
    }

    return (
      `⏰ ${this.formatter.bold("Cron Commands")}\n\n` +
      `• ${this.formatter.code("/cron list")} — list scheduled jobs\n` +
      `• ${this.formatter.code("/cron toggle <id>")} — enable/pause a job\n` +
      `• ${this.formatter.code("/cron remove <id>")} — delete a job`
    );
  }

  async handleWake(args = ""): Promise<string> {
    const parts = args.trim().split(/\s+/).filter(Boolean);
    const sub = parts[0]?.toLowerCase();

    if (!sub || sub === "list") {
      const res = await this.client.request<WakeListResult>("wakeList");
      const subs = res?.subscriptions ?? [];
      return this.formatWakeList(subs);
    }

    if (sub === "history" || sub === "status") {
      const res = await this.client.request<WakeStatusResult>("wakeStatus");
      const history = res?.history ?? [];
      let out = `⚡ ${this.formatter.bold("Wake History")} (fired ${res?.fired_total ?? 0}, skipped ${res?.skipped_total ?? 0})\n\n`;
      if (history.length === 0) {
        out += "No wake activity yet.";
      }
      for (const h of history.slice(-15).reverse()) {
        const icon = h.action === "fired" ? "✅" : "⏭️";
        out += `${icon} ${this.formatter.bold(h.subscription)} ${this.formatter.code(`[${h.event_kind}]`)}\n`;
        const detail = h.result ?? h.detail;
        if (detail) {
          out += `  ${detail.slice(0, 120)}\n`;
        }
      }
      return this.formatter.truncate(out.trimEnd());
    }

    if (sub === "remove" || sub === "rm") {
      const id = parts[1];
      if (!id) {
        return this.formatError(
          "Missing subscription ID",
          `Usage: ${this.formatter.code("/wake remove <id>")}`,
        );
      }
      const res = await this.client.request<{ removed: boolean }>(
        "wakeRemove",
        {
          id,
        },
      );
      return res?.removed
        ? `🗑️ ${this.formatter.bold("Wake Subscription Removed")}\n\nID: ${id}`
        : `⚠️ Wake subscription ${id} not found.`;
    }

    if (sub === "toggle") {
      const id = parts[1];
      if (!id) {
        return this.formatError(
          "Missing subscription ID",
          `Usage: ${this.formatter.code("/wake toggle <id>")}`,
        );
      }
      const res = await this.client.request<{ enabled: boolean }>(
        "wakeToggle",
        { id },
      );
      const state = res.enabled ? "enabled" : "paused";
      return `⚡ ${this.formatter.bold("Wake Subscription Toggled")}\n\nID: ${id} is now ${state}.`;
    }

    return (
      `⚡ ${this.formatter.bold("Wake Commands")}\n\n` +
      `• ${this.formatter.code("/wake list")} — list event subscriptions\n` +
      `• ${this.formatter.code("/wake history")} — recent fired/skipped wakes\n` +
      `• ${this.formatter.code("/wake toggle <id>")} — enable/pause a subscription\n` +
      `• ${this.formatter.code("/wake remove <id>")} — delete a subscription\n\n` +
      `Create subscriptions from the agent via WakeTool, e.g. event patterns: team.completed, task.completed, artifact.created, cron.job_finished`
    );
  }

  formatWakeList(subs: WakeSubscriptionPayload[]): string {
    if (subs.length === 0) return "No wake subscriptions configured.";
    let out = `⚡ ${this.formatter.bold("Wake Subscriptions")} (${subs.length})\n\n`;
    for (const s of subs) {
      const state = s.enabled ? "🟢 active" : "⏸️ paused";
      out += `• ${this.formatter.bold(s.name)} (${this.formatter.code(s.id)})\n`;
      out += `  Events: ${this.formatter.code(s.event_pattern)} [${state}]\n`;
      out += `  Prompt: ${s.prompt}\n`;
      if (s.last_fired) out += `  Last fired: ${s.last_fired}\n`;
      out += "\n";
    }
    return this.formatter.truncate(out.trimEnd());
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
          `• ${this.formatter.code("/spec run <name> [task_id]")} — show next pending task`
        );
    }
  }

  async handleMemory(args = ""): Promise<string> {
    const parts = args.trim().split(/\s+/).filter(Boolean);
    const sub = parts[0]?.toLowerCase();

    if (!sub || sub === "list") {
      // Wire shape is { memories, count } (scm_memory_list) — the old
      // `entries` read made gateway /memory list always render empty.
      const res = await this.client.request<MemoryListResult>("memoryList");
      const entries = res?.memories ?? [];
      if (entries.length === 0) return "No long-term memories stored.";
      let out = `🧠 ${this.formatter.bold("Long-Term Memory")} (${entries.length})\n\n`;
      for (const m of entries) {
        out += `• [${m.category}] ${this.formatter.code(m.id)}: ${m.content}\n`;
      }
      return this.formatter.truncate(out.trimEnd());
    }

    if (sub === "add") {
      const content = parts.slice(1).join(" ").trim();
      if (!content) {
        return this.formatError(
          "Missing content",
          `Usage: ${this.formatter.code("/memory add <text>")}`,
        );
      }
      // Wire shape is { memory: entry, created } (scm_memory_add) — the
      // old `res.id` read printed "ID: undefined".
      const res = await this.client.request<MemoryAddResult>("memoryAdd", {
        content,
        category: "general",
      });
      return `🧠 ${this.formatter.bold("Memory Stored")}\n\nID: ${this.formatter.code(res?.memory?.id ?? "unknown")}`;
    }

    if (sub === "delete" || sub === "rm") {
      const id = parts[1];
      if (!id) {
        return this.formatError(
          "Missing ID",
          `Usage: ${this.formatter.code("/memory delete <id>")}`,
        );
      }
      const res = await this.client.request<{ deleted: boolean }>(
        "memoryDelete",
        { id },
      );
      return res?.deleted
        ? `🗑️ ${this.formatter.bold("Memory Deleted")}\n\nID: ${id}`
        : `⚠️ Memory ${id} not found.`;
    }

    if (sub === "clear") {
      // Wire shape is { cleared: count } (scm_memory_clear) — a number, so
      // truthiness treated a successful clear of an empty store (0) as
      // failure.
      const res = await this.client.request<MemoryClearResult>("memoryClear");
      return `🗑️ ${this.formatter.bold("All Memories Cleared")} (${res?.cleared ?? 0})`;
    }

    if (sub === "stats") {
      const res =
        await this.client.request<Record<string, unknown>>("memoryStats");
      return (
        `🧠 ${this.formatter.bold("Memory Stats")}\n\n` +
        this.formatter.codeBlock(JSON.stringify(res, null, 2), "json")
      );
    }

    return (
      `🧠 ${this.formatter.bold("Memory Commands")}\n\n` +
      `• ${this.formatter.code("/memory list")} — list memories\n` +
      `• ${this.formatter.code("/memory add <text>")} — add a memory\n` +
      `• ${this.formatter.code("/memory delete <id>")} — delete by ID\n` +
      `• ${this.formatter.code("/memory stats")} — memory statistics\n` +
      `• ${this.formatter.code("/memory clear")} — clear all memories`
    );
  }

  async handleRate(args = ""): Promise<string> {
    const rating = args.trim().toLowerCase();
    if (!["good", "bad", "neutral"].includes(rating)) {
      return this.formatError(
        "Invalid rating",
        `Expected ${this.formatter.code("good")}, ${this.formatter.code("bad")}, or ${this.formatter.code("neutral")}.`,
      );
    }
    await this.client.request("evolution.rateTrajectory", { rating });
    return `⭐ Rating ${this.formatter.bold(rating)} recorded. Thank you!`;
  }

  async handleTeam(args = ""): Promise<string> {
    const trimmed = args.trim();
    const parts = trimmed.split(/\s+/);
    const sub = parts[0]?.toLowerCase() || "";
    const rest = parts.slice(1).join(" ").trim();

    try {
      switch (sub) {
        case "list":
        case "ls": {
          const result = await this.client.request<{
            teams: TeamListItem[];
            count: number;
          }>("teamList");
          return this.formatTeamList(result.teams || []);
        }
        case "run": {
          if (!rest) {
            return `Usage: ${this.formatter.code("/team run <template | task prompt>")}`;
          }
          let mode = "parallel";
          let count = 2;
          let project: string | undefined = undefined;
          let workingStr = rest;

          // Check for project targeting: in <project> or --project <project>
          const projectMatch = workingStr.match(
            /(?:^|\s)(?:in|--project)\s+([^\s]+)(?:\s+|$)/i,
          );
          if (projectMatch) {
            project = projectMatch[1];
            workingStr = (
              workingStr.slice(0, projectMatch.index) +
              " " +
              workingStr.slice(projectMatch.index! + projectMatch[0].length)
            ).trim();
          }

          let task = workingStr;

          if (workingStr.endsWith(".json") || workingStr.endsWith(".dag")) {
            mode = "dag";
          }

          const modeMatch = workingStr.match(
            /^(parallel|sequence|dag)\s+(.*)$/i,
          );
          if (modeMatch) {
            mode = modeMatch[1].toLowerCase();
            const afterMode = modeMatch[2].trim();
            const countMatch = afterMode.match(/^(\d+)\s+(.*)$/);
            if (countMatch) {
              count = parseInt(countMatch[1], 10);
              task = countMatch[2].trim();
            } else {
              task = afterMode;
            }
          }
          const result = await this.client.request<{
            team_id: string;
            status: string;
            success: boolean;
            total_tokens?: number;
            total_cost_usd?: number;
            duration_ms?: number;
            cwd?: string;
            project?: string;
          }>("teamSpawnAndRun", {
            mode,
            task,
            count: mode === "parallel" ? count : undefined,
            project,
          });
          return this.formatTeamRunResult(result, mode, task, project);
        }
        case "status": {
          if (!rest) {
            return `Usage: ${this.formatter.code("/team status <team-id>")}`;
          }
          const result = await this.client.request<{
            team: TeamDetail;
            summary: TeamSummary;
          }>("teamStatus", { team_id: rest });
          return this.formatTeamCard(result.team, result.summary);
        }
        case "results": {
          if (!rest) {
            return `Usage: ${this.formatter.code("/team results <team-id>")}`;
          }
          const result = await this.client.request<TeamResultsResult>(
            "teamResults",
            { team_id: rest },
          );
          return this.formatTeamResults(result);
        }
        case "abort":
        case "stop": {
          if (!rest) {
            return `Usage: ${this.formatter.code("/team abort <team-id>")}`;
          }
          const result = await this.client.request<{
            team_id: string;
            aborted: boolean;
          }>("teamAbort", { team_id: rest });
          return `🛑 ${this.formatter.bold("Team Aborted")}: ${this.formatter.code(result.team_id)}`;
        }
        case "pause": {
          if (!rest) {
            return `Usage: ${this.formatter.code("/team pause <team-id>")}`;
          }
          const result = await this.client.request<TeamActionAck>("teamPause", {
            team_id: rest,
          });
          return `⏸️ ${this.formatter.bold("Pause requested")}: ${this.formatter.code(result.team_id)} — ${result.message}`;
        }
        case "resume": {
          if (!rest) {
            return `Usage: ${this.formatter.code("/team resume <team-id>")}`;
          }
          const result = await this.client.request<TeamActionAck>(
            "teamResume",
            { team_id: rest },
          );
          return `▶️ ${this.formatter.bold("Team Resumed")}: ${this.formatter.code(result.team_id)}`;
        }
        default:
          return (
            `👥 ${this.formatter.bold("Kervan Multi-Agent Teams")}\n\n` +
            `Usage:\n` +
            `• ${this.formatter.code("/team list")} — List recent and active teams\n` +
            `• ${this.formatter.code("/team run <task>")} — Spawn and execute a team\n` +
            `• ${this.formatter.code("/team status <id>")} — View status and progress card\n` +
            `• ${this.formatter.code("/team results <id>")} — Per-agent results, tokens and cost\n` +
            `• ${this.formatter.code("/team pause <id>")} — Pause at next checkpoint\n` +
            `• ${this.formatter.code("/team resume <id>")} — Resume a paused team\n` +
            `• ${this.formatter.code("/team abort <id>")} — Stop an active team`
          );
      }
    } catch (err: any) {
      return this.formatError(
        "Team command failed",
        err?.message || String(err),
      );
    }
  }

  formatTeamList(teams: TeamListItem[]): string {
    if (teams.length === 0) return "No teams found.";
    let out = `👥 ${this.formatter.bold("Teams")} (${teams.length})\n\n`;
    for (const t of teams) {
      const statusIcon =
        t.status === "completed"
          ? "✅"
          : t.status === "failed"
            ? "❌"
            : t.status === "running"
              ? "⏳"
              : "⏸️";
      out += `• ${this.formatter.bold(t.id)} [${t.mode}] ${statusIcon} ${t.status}\n`;
      out += `  Task: ${this.formatter.truncate(t.task, 60)}\n`;
      const counts = teamProgressCounts(t.agents);
      out += `  Agents: ${counts.completed}/${counts.total}`;
      if (t.total_tokens) {
        out += ` | Tokens: ${t.total_tokens.toLocaleString()}`;
      }
      if (t.total_cost_usd) {
        out += ` | Cost: $${t.total_cost_usd.toFixed(4)}`;
      }
      out += "\n\n";
    }
    return this.formatter.truncate(out.trimEnd());
  }

  // Gateway-friendly mirror of the CLI's renderTeamResults (teamResults.ts is
  // ANSI-rich and CLI-owned); same layout, formatter primitives instead.
  formatTeamResults(res: TeamResultsResult): string {
    const statusIcon =
      res.status === "completed"
        ? "✅"
        : res.status === "failed"
          ? "❌"
          : res.status === "running"
            ? "⏳"
            : "⏸️";
    let out = `👥 ${this.formatter.bold("Team Results")} (${res.team_id}) ${statusIcon} ${res.status}\n`;

    const hasResults = Object.keys(res.results).length > 0;
    if (!hasResults && (res.status === "running" || res.status === "pending")) {
      out += `\nNo completed agent results yet — ${this.formatter.code(`/team status ${res.team_id}`)} for progress\n`;
    }

    if (res.agents.length === 0) {
      out += "\nNo agent results recorded.\n";
    } else {
      for (const agent of res.agents) {
        const icon =
          agent.status === "completed"
            ? "✅"
            : agent.status === "failed"
              ? "❌"
              : agent.status === "running"
                ? "⏳"
                : "•";
        out += `\n${icon} ${this.formatter.bold(agent.id)} ${agent.status}\n`;
        const meta = `${agent.tokens_used.toLocaleString()} tokens · $${agent.cost_usd.toFixed(4)}`;
        if (agent.status === "completed") {
          const text = res.results[agent.id];
          if (text) {
            for (const line of text.split("\n")) {
              out += `${line}\n`;
            }
          } else {
            out += "(no result text)\n";
          }
          out += `${meta}\n`;
        } else if (agent.status === "failed") {
          out += `${agent.error || "(no error text)"}\n`;
          out += `${meta}\n`;
        }
      }
    }

    out += `\n${res.total_tokens.toLocaleString()} tokens · $${res.total_cost_usd.toFixed(4)}`;
    return this.formatter.truncate(out.trimEnd());
  }

  formatTeamCard(team: TeamDetail, summary?: TeamSummary): string {
    // The wire TeamSummary carries no status — the team's own status is
    // the source of truth.
    const status = team.status;
    const statusIcon =
      status === "completed"
        ? "✅"
        : status === "failed"
          ? "❌"
          : status === "running"
            ? "⏳"
            : "⏸️";
    let out = `👥 ${this.formatter.bold(`Team: ${team.id}`)} [${team.mode.toUpperCase()}] ${statusIcon} ${status}\n\n`;
    out += `Task: ${team.task}\n`;

    if (summary) {
      out += `Agents: ${summary.completed_count}/${summary.total_agents} completed`;
      if (summary.failed_count > 0) {
        out += ` (${summary.failed_count} failed)`;
      }
      out += "\n";
    }

    if (team.agents && team.agents.length > 0) {
      out += `\n${this.formatter.bold("Agents:")}\n`;
      for (const a of team.agents) {
        const aIcon =
          a.status === "completed"
            ? "✅"
            : a.status === "failed"
              ? "❌"
              : a.status === "running"
                ? "⏳"
                : "⚪";
        const role = a.name ? ` (${a.name})` : "";
        const deps =
          a.dependencies && a.dependencies.length > 0
            ? ` ← [${a.dependencies.join(", ")}]`
            : "";
        out += `  ${aIcon} ${this.formatter.code(a.id)}${role}${deps}: ${a.status}\n`;
      }
    }

    if (team.total_tokens || summary?.total_tokens) {
      const tokens = team.total_tokens || summary?.total_tokens || 0;
      out += `\nTotal Tokens: ${tokens.toLocaleString()}`;
    }
    if (team.total_cost_usd || summary?.total_cost_usd) {
      const cost = team.total_cost_usd || summary?.total_cost_usd || 0;
      out += ` | Total Cost: $${cost.toFixed(4)}`;
    }

    return this.formatter.truncate(out.trimEnd());
  }

  formatTeamRunResult(
    result: {
      team_id: string;
      status: string;
      success: boolean;
      total_tokens?: number;
      total_cost_usd?: number;
      duration_ms?: number;
      cwd?: string;
      project?: string;
    },
    mode: string,
    task: string,
    project?: string,
  ): string {
    const badge = result.success ? "✅ Succeeded" : "❌ Failed";
    let out = `🚀 ${this.formatter.bold("Team Execution Started")}\n\n`;
    out += `• ${this.formatter.bold("ID")}: ${this.formatter.code(result.team_id)}\n`;
    if (project || result.project) {
      out += `• ${this.formatter.bold("Project")}: ${this.formatter.code(project || result.project || "")}\n`;
    }
    out += `• ${this.formatter.bold("Mode")}: ${mode}\n`;
    out += `• ${this.formatter.bold("Task")}: ${this.formatter.truncate(task, 80)}\n`;
    out += `• ${this.formatter.bold("Result")}: ${badge} (${result.status})\n`;
    if (result.duration_ms) {
      out += `• ${this.formatter.bold("Duration")}: ${(result.duration_ms / 1000).toFixed(1)}s\n`;
    }
    if (result.total_tokens) {
      out += `• ${this.formatter.bold("Tokens")}: ${result.total_tokens.toLocaleString()}\n`;
    }
    if (result.total_cost_usd) {
      out += `• ${this.formatter.bold("Cost")}: $${result.total_cost_usd.toFixed(4)}\n`;
    }
    return this.formatter.truncate(out.trimEnd());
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

    if (subcmd === "sync") {
      return "🔄 To synchronize ecosystem catalog layers, run `kervan-team catalog sync` from the terminal.";
    }

    if (subcmd === "search" || subcmd === "query") {
      const queryStr = parts.slice(1).join(" ");
      if (!queryStr) {
        return "Usage: /catalog search <query>";
      }
      try {
        const entries = await this.client.request<any[]>("catalogQuery", {
          query: queryStr,
          limit: 25,
        });
        const list = Array.isArray(entries)
          ? entries
          : (entries as any)?.entries || [];
        if (list.length === 0) {
          return `📋 No catalog entries matched '${queryStr}'.`;
        }
        let out = `📋 ${this.formatter.bold("Kervan Catalog Search")} for '${queryStr}' (${list.length} items)\n\n`;
        for (const e of list) {
          out += `• [${e.category}] ${this.formatter.bold(e.name)} — ${this.formatter.code(e.relative_path || e.urn)}\n`;
        }
        return this.formatter.truncate(out.trimEnd());
      } catch (err: any) {
        return this.formatError(
          "Catalog search failed",
          err?.message || String(err),
        );
      }
    }

    if (subcmd === "decisions") {
      try {
        const result =
          await this.client.request<MemoryListResult>("memoryList");
        const memories = Array.isArray(result?.memories) ? result.memories : [];
        const decisions = memories.filter(
          (m) => String(m?.category ?? "").toLowerCase() === "decision",
        );
        if (decisions.length === 0) {
          return "🧠 No architectural decisions in memory. Backfill with `kervan-team catalog extract-decisions <urn>`.";
        }
        let out = `🧠 ${this.formatter.bold("Architectural Decisions")} (${decisions.length})\n\n`;
        for (const d of decisions) {
          const importance =
            typeof d.importance === "number"
              ? ` ${this.formatter.code(d.importance.toFixed(2))}`
              : "";
          const content = String(d.content ?? "").replace(/\s+/g, " ");
          out += `• ${this.formatter.code(d.id)}${importance} ${this.formatter.truncate(content, 160)}\n`;
          if (d.source) {
            out += `  ↳ ${d.source}\n`;
          }
        }
        return this.formatter.truncate(out.trimEnd());
      } catch (err: any) {
        return this.formatError(
          "Decision listing failed",
          err?.message || String(err),
        );
      }
    }

    // Default: list
    try {
      const category = parts[0] === "list" ? parts[1] : parts[0];
      const entries = await this.client.request<any[]>("catalogList", {
        category,
        limit: 25,
      });
      const list = Array.isArray(entries)
        ? entries
        : (entries as any)?.entries || [];
      if (list.length === 0) {
        return "📋 No catalog entries found.";
      }
      let out = `📋 ${this.formatter.bold("Kervan Central Catalog")} (${list.length} items)\n\n`;
      for (const e of list) {
        out += `• [${e.category}] ${this.formatter.bold(e.name)} — ${this.formatter.code(e.relative_path || e.urn)}\n`;
      }
      return this.formatter.truncate(out.trimEnd());
    } catch (err: any) {
      return this.formatError(
        "Catalog list failed",
        err?.message || String(err),
      );
    }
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
        const res = await this.client.request<any>("trust.list", {});
        const enabled = Boolean(res?.enabled);
        const workspaces: any[] = Array.isArray(res?.workspaces)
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

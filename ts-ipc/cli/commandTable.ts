/**
 * The /help display table: one row per user-visible command, grouped by
 * section. /help renders ONLY this table while dispatch is served by
 * allModularCommands first, so every modular name/alias MUST have a row here
 * (pinned by the drift guard in cli_registry.test.ts).
 *
 * Rows are display-only by contract (#289): a row handler fires only for
 * inline-only commands that the modular registry cannot serve (/voice and
 * /help). Those handlers are injected by cli.ts because they close over
 * REPL state (readline, streaming flags) that must stay in the REPL loop;
 * extracted commands (history, doc, telegram) keep display rows without
 * handlers.
 */
export interface InlineCommandEntry {
  names: string[];
  section?: string;
  help?: string;
  label?: string;
  handler?: (args: string) => Promise<void> | void;
}

export interface InlineCommandHandlers {
  voice: (args: string) => Promise<void> | void;
  help: () => Promise<void> | void;
}

export function buildCommandTable(
  handlers: InlineCommandHandlers,
): InlineCommandEntry[] {
  return ([] = [
    // ── Conversation ──
    {
      names: ["/compact"],
      section: "Conversation",
      help: "Compress conversation context",
    },
    {
      names: ["/think"],
      section: "Conversation",
      help: "Toggle extended thinking mode",
    },
    {
      names: ["/model"],
      section: "Conversation",
      help: "Show or switch model: /model [list|route|budget|<name>]",
    },
    {
      names: ["/history"],
      section: "Conversation",
      help: "Recent conversation: /history [n]",
    },
    {
      names: ["/abort"],
      section: "Conversation",
      help: "Cancel current request",
    },
    {
      names: ["/debug"],
      section: "Conversation",
      help: "Toggle timing debug for next query",
    },

    // ── Projects & Git ──
    {
      names: ["/projects", "/project"],
      section: "Projects & Git",
      help: "List, switch, inspect projects & fleet: /project [list|focus <id|idx>|status <id|idx>|new <path>|desc <id>|remove <id|idx>|prune]",
    },
    {
      names: ["/home"],
      section: "Projects & Git",
      help: "Switch to Home HQ orchestrator session",
    },
    {
      names: ["/back"],
      section: "Projects & Git",
      help: "Switch back to the previous project session",
    },
    {
      names: ["/git"],
      section: "Projects & Git",
      help: "Git status; subcommands below",
    },
    {
      names: [],
      section: "Projects & Git",
      label: "/git pr list|create",
      help: "Pull request management",
    },
    {
      names: [],
      section: "Projects & Git",
      label: "/git branch",
      help: "List branches",
    },
    {
      names: [],
      section: "Projects & Git",
      label: "/git conflict",
      help: "Check for merge conflicts",
    },
    {
      names: ["/diff"],
      section: "Projects & Git",
      help: "Git diff summary",
    },
    {
      names: ["/commit"],
      section: "Projects & Git",
      help: "Stage all and commit: /commit <message>",
    },

    // ── Tools & Extensions ──
    {
      names: ["/tools"],
      section: "Tools & Extensions",
      help: "List registered tools",
    },
    {
      names: ["/mcp"],
      section: "Tools & Extensions",
      help: "List MCP servers (/mcp refresh [server] refreshes)",
    },
    {
      names: ["/skills"],
      section: "Tools & Extensions",
      help: "List discovered skills",
    },
    {
      names: ["/plugins"],
      section: "Tools & Extensions",
      help: "List discovered plugins",
    },
    {
      names: ["/find"],
      section: "Tools & Extensions",
      help: "Omni-discovery search across memory, decisions, incidents, and fleet deliverables",
    },
    {
      names: ["/mesh"],
      section: "Tools & Extensions",
      help: "Inspect fleet mesh status, discover peers, initiate pairing, and manage trust tiers",
    },

    // ── Templates & Automation ──
    {
      names: ["/template"],
      section: "Templates & Automation",
      help: "Workflow templates: /template list|create|delete|export|import",
    },
    {
      names: ["/task", "/tasks"],
      section: "Templates & Automation",
      help: "Background tasks: /task run|list|status|stop (/tasks = full alias)",
    },
    {
      names: ["/spec"],
      section: "Templates & Automation",
      help: "Spec workflow: /spec list|new|show|status|run",
    },
    {
      names: ["/cron"],
      section: "Templates & Automation",
      help: "Scheduled tasks: /cron add|list|remove|toggle",
    },
    {
      names: ["/wake"],
      section: "Templates & Automation",
      help: "Event wake-ups: /wake add|list|history|remove|toggle",
    },
    {
      names: ["/memory"],
      section: "Templates & Automation",
      help: "Memory system: /memory list|add|delete|clear|archive|restore|archives|cleanup|stats|reload|proposals|approve|reject",
    },
    {
      names: ["/team", "/teams"],
      section: "Templates & Automation",
      help: "Sub-agent teams: /team list|run <task>|status|abort|pause|resume",
    },

    // ── Telemetry & Permissions ──
    {
      names: ["/telemetry"],
      section: "Telemetry & Permissions",
      help: "Telemetry: /telemetry [status|on|off|stats|trends|export]",
    },
    {
      names: ["/permission"],
      section: "Telemetry & Permissions",
      help: "Permission gate grants: /permission status|grant|revoke",
    },
    {
      names: ["/permissions"],
      section: "Telemetry & Permissions",
      help: "Permission rules & mode: /permissions [allow|deny|ask|mode|timeout|persist|remove]",
    },

    // ── Input & Integrations ──
    {
      names: ["/doc"],
      section: "Input & Integrations",
      help: "Attach PDF/DOCX document for next message",
    },
    {
      names: ["/voice"],
      section: "Input & Integrations",
      help: "Voice input (requires whisper.cpp)",
      handler: handlers.voice,
    },
    {
      names: [],
      section: "Input & Integrations",
      label: "@file.pdf",
      help: "Attach file: @photo.png @doc.pdf @doc.docx",
    },
    {
      names: ["/telegram"],
      section: "Input & Integrations",
      help: "Manage Telegram gateway: /telegram start|stop|status",
    },

    // ── Session & Info ──
    {
      names: ["/tokens", "/token"],
      section: "Session & Info",
      help: "Show token usage stats",
    },
    {
      names: ["/search"],
      section: "Session & Info",
      help: "Search conversation history: /search <query> [limit]",
    },
    {
      names: ["/export"],
      section: "Session & Info",
      help: "Export session transcript to Markdown: /export [path]",
    },
    {
      names: ["/status"],
      section: "Session & Info",
      help: "Daemon connection & session overview",
    },
    {
      names: ["/rate"],
      section: "Session & Info",
      help: "Rate the last interaction: /rate <good|bad|neutral>",
    },
    {
      names: ["/evolution"],
      section: "Session & Info",
      help: "Trajectory attribution: /evolution [stats [--json]|candidates [--limit N]|export --out <path>]",
    },
    {
      names: ["/cost"],
      section: "Session & Info",
      help: "Show cost estimate",
    },
    {
      names: ["/session"],
      section: "Session & Info",
      help: "Show current session info",
    },
    {
      names: ["/health"],
      section: "Session & Info",
      help: "Tool health overview: /health [all]",
    },
    {
      names: ["/verbose"],
      section: "Session & Info",
      help: "Verbose output controls: /verbose [on|off|status]",
    },
    {
      names: ["/config"],
      section: "Session & Info",
      help: "View or mutate configuration: /config [reload | set <key> <value> [--confirm]]",
    },
    {
      names: ["/clear"],
      section: "Session & Info",
      help: "Clear screen",
    },
    {
      names: ["/help"],
      section: "Session & Info",
      help: "Show this help",
      handler: handlers.help,
    },
    {
      names: ["/quit", "/exit", "/q"],
      section: "Session & Info",
      help: "Disconnect (daemon keeps running; aliases: /exit, /q)",
    },
    {
      names: ["/shutdown"],
      section: "Session & Info",
      help: "Stop the daemon process",
    },
  ]);
}

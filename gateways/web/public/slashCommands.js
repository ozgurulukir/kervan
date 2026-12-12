/**
/**
 * Slash-command list for the composer menu (#1083).
 *
 * A static client-side projection of ts-ipc/gateway/commands/registry.ts
 * (CANONICAL_COMMAND_REGISTRY). gateways/web/src/slashMenuParity.test.ts
 * pins names, descriptions, usage strings and the privileged flag against
 * that registry, so the projection cannot drift silently the way a
 * hand-copied list would — and slashMenu.js (the menu behaviour) stays
 * under the 300-line file cap. index.html loads this file first;
 * slashMenu.js reads window.KervanSlashCommands at create() time and
 * treats a missing list as an inert menu, never a fatal page.
 */
(function () {
  "use strict";

  const COMMANDS = [
    { name: "/tools", description: "List registered tools", privileged: false },
    {
      name: "/health",
      description: "Tool health status",
      usage: "/health [all]",
      privileged: false,
    },
    { name: "/skills", description: "List loaded skills", privileged: false },
    {
      name: "/mcp",
      description: "MCP servers (live state)",
      usage: "/mcp [refresh [server]]",
      privileged: false,
    },
    {
      name: "/plugins",
      description: "List installed plugins",
      privileged: false,
    },
    {
      name: "/compact",
      description: "Compact conversation context",
      privileged: true,
    },
    {
      name: "/think",
      description: "Toggle extended thinking mode tips",
      privileged: false,
    },
    {
      name: "/model",
      description: "View or switch model",
      usage: "/model [name]",
      privileged: true,
    },
    { name: "/diff", description: "Show git diff", privileged: false },
    {
      name: "/commit",
      description: "Commit git changes",
      usage: "/commit <message>",
      privileged: true,
    },
    { name: "/git", description: "Show git status", privileged: false },
    { name: "/abort", description: "Abort the current task", privileged: true },
    {
      name: "/help",
      description: "Show available commands",
      privileged: false,
    },
    {
      name: "/status",
      description: "Show gateway and daemon status",
      privileged: false,
    },
    {
      name: "/start",
      description: "Show the welcome message",
      privileged: false,
    },
    {
      name: "/clear",
      description: "Clear the current session conversation",
      privileged: true,
    },
    {
      name: "/shutdown",
      description: "Shut down the daemon",
      privileged: true,
    },
    {
      name: "/quit",
      description: "Disconnect gateway; daemon stays running",
      usage: "Disconnect gateway",
      privileged: false,
    },
    {
      name: "/memory",
      description: "Manage long-term memory",
      usage: "/memory list|add <text>|delete <id>|clear|stats|archive",
      privileged: true,
    },
    {
      name: "/cron",
      description: "Scheduled cron jobs",
      usage: "/cron list|add|remove|toggle",
      privileged: true,
    },
    {
      name: "/wake",
      description: "Event-driven wake subscriptions",
      usage: "/wake list|history|remove|toggle",
      privileged: true,
    },
    {
      name: "/projects",
      description: "Manage projects and background fleet",
      usage:
        "/projects [list|focus <id|idx>|status <id|idx>|new <path> [--trust] [--scope full|read-only]|desc <id>|remove <id|idx>|prune]",
      privileged: true,
    },
    {
      name: "/project",
      description: "Manage projects and background fleet",
      usage:
        "/project [list|focus <id|idx>|status <id|idx>|new <path> [--trust] [--scope full|read-only]|desc <id>|remove <id|idx>|prune]",
      privileged: true,
    },
    {
      name: "/home",
      description: "Switch to Home HQ orchestrator session",
      usage: "/home",
      privileged: false,
    },
    {
      name: "/back",
      description: "Switch back to the previous project session",
      usage: "/back",
      privileged: false,
    },
    {
      name: "/task",
      description: "Background tasks: create, list, status, stop",
      usage: "/task <description> | run|list|status|stop",
      privileged: true,
    },
    { name: "/tasks", description: "List background tasks", privileged: false },
    {
      name: "/task_stop",
      description: "Stop a background task",
      usage: "/task_stop <id>",
      privileged: true,
    },
    {
      name: "/history",
      description: "Recent conversation",
      usage: "/history [n]",
      privileged: false,
    },
    {
      name: "/export",
      description: "Export conversation history",
      usage: "/export [path]",
      privileged: false,
    },
    {
      name: "/search",
      description: "Search conversation history",
      usage: "/search <query>",
      privileged: false,
    },
    {
      name: "/find",
      description: "Omni-discovery across memory, decisions, and deliverables",
      usage:
        "/find <query> [--scope all|memory|deliverable|decision|incident|mesh] [--mesh] [--cross-project] [--limit N]",
      privileged: false,
    },
    {
      name: "/mesh",
      description:
        "Inspect fleet mesh status, discover peers, and manage trust tiers",
      usage:
        "/mesh [status|peers|scan [--no-probe] [--timeout <ms>]|pending|pair <endpoint|alias>|approve <id> [--tier <tier>] [--projects <p1,p2|*>]|reject <id>|block <id>|unblock <id> [--tier <tier>]|remove <id>|set-tier <id> <tier>|set-projects <id> <projects>]",
      privileged: true,
    },
    {
      name: "/spec",
      description: "Spec-driven development workflow",
      usage: "/spec list|new|show|status|run|edit",
      privileged: true,
    },
    {
      name: "/team",
      description: "Multi-agent team workflow orchestration",
      usage:
        "/team list | /team run <template|task> | /team status <id> | /team results <id> | /team pause <id> | /team resume <id> | /team abort <id>",
      privileged: true,
    },
    {
      name: "/rate",
      description: "Rate the last assistant response",
      usage: "/rate good|bad|neutral",
      privileged: false,
    },
    {
      name: "/evolution",
      description: "List pending auto-extracted skill candidates",
      usage: "/evolution candidates [--limit N]",
      privileged: false,
    },
    {
      name: "/catalog",
      description:
        "Query central catalog, asset history, freshness causality, and extracted decisions",
      usage:
        "/catalog [list [category]|status <target>|inspect <target>|search <query>|history <target> [--at <spec>]|why <target> [--at <spec>]|decisions]",
      privileged: false,
    },
    {
      name: "/session",
      description: "Session info and list: /session [list|info]",
      usage: "/session [list|info]",
      privileged: false,
    },
    {
      name: "/sessions",
      description: "List active sessions (alias for /session list)",
      usage: "/sessions",
      privileged: false,
    },
    {
      name: "/config",
      description: "View or reload configuration: /config [reload|show]",
      usage: "/config [reload|show]",
      privileged: true,
    },
    {
      name: "/trust",
      description:
        "Workspace trust registry (authenticated operator command; grants persist to the global config)",
      usage:
        "/trust list | add <path> [--scope full|read-only] | revoke <path|sha256>",
      privileged: true,
    },
  ];

  window.KervanSlashCommands = { COMMANDS };
})();

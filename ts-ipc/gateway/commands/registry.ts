/**
 * Canonical slash-command registry shared by every chat surface (CLI help,
 * Telegram/WhatsApp/Feishu/Web gateways). `commandBridge.ts` re-exports it so
 * the public SDK surface stays unchanged.
 */

import { MESH_USAGE } from "../../mesh/commandSpec.js";
import type { CommandDefinition } from "../types.js";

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
  "/compact": { description: "Compact conversation context", privileged: true },
  "/think": { description: "Toggle extended thinking mode tips" },
  "/model": {
    description: "View or switch model",
    usage: "/model [name]",
    privileged: true,
  },
  "/diff": { description: "Show git diff" },
  "/commit": {
    description: "Commit git changes",
    usage: "/commit <message>",
    privileged: true,
  },
  "/git": { description: "Show git status" },
  "/abort": { description: "Abort the current task", privileged: true },
  "/help": { description: "Show available commands" },
  "/status": { description: "Show gateway and daemon status" },
  "/start": { description: "Show the welcome message" },
  "/clear": {
    description: "Clear the current session conversation",
    privileged: true,
  },
  "/shutdown": { description: "Shut down the daemon", privileged: true },
  "/quit": {
    description: "Disconnect gateway; daemon stays running",
    usage: "Disconnect gateway",
  },
  "/memory": {
    description: "Manage long-term memory",
    usage: "/memory list|add <text>|delete <id>|clear|stats|archive|reload",
    privileged: true,
  },
  "/cron": {
    description: "Scheduled cron jobs",
    usage: "/cron list|add|remove|toggle",
    privileged: true,
  },
  "/wake": {
    description: "Event-driven wake subscriptions",
    usage: "/wake list|history|remove|toggle",
    privileged: true,
  },
  "/projects": {
    description: "Manage projects and background fleet",
    usage:
      "/projects [list|focus <id|idx>|status <id|idx>|new <path> [--trust] [--scope full|read-only]|desc <id>|remove <id|idx>|prune]",
    privileged: true,
  },
  "/project": {
    description: "Manage projects and background fleet",
    usage:
      "/project [list|focus <id|idx>|status <id|idx>|new <path> [--trust] [--scope full|read-only]|desc <id>|remove <id|idx>|prune]",
    privileged: true,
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
    privileged: true,
  },
  "/tasks": { description: "List background tasks" },
  "/task_stop": {
    description: "Stop a background task",
    usage: "/task_stop <id>",
    privileged: true,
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
    usage: MESH_USAGE,
    privileged: true,
  },
  "/spec": {
    description: "Spec-driven development workflow",
    usage: "/spec list|new|show|status|run|edit",
    privileged: true,
  },
  "/team": {
    description: "Multi-agent team workflow orchestration",
    usage:
      "/team list | /team run <template|task> | /team status <id> | /team results <id> | /team pause <id> | /team resume <id> | /team abort <id>",
    privileged: true,
  },
  "/rate": {
    description: "Rate the last assistant response",
    usage: "/rate good|bad|neutral",
  },
  "/evolution": {
    description: "List pending auto-extracted skill candidates",
    usage: "/evolution candidates [--limit N]",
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
    privileged: true,
  },
  "/trust": {
    description:
      "Workspace trust registry (authenticated operator command; grants persist to the global config)",
    usage:
      "/trust list | add <path> [--scope full|read-only] | revoke <path|sha256>",
    privileged: true,
  },
};

export function isPrivilegedCommand(command: string): boolean {
  return CANONICAL_COMMAND_REGISTRY[command.toLowerCase()]?.privileged === true;
}

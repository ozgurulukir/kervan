/**
 * Shared renderers for the gateway command bridge: registry-backed help,
 * listing/summary cards and status lines. Pure (formatter-injected) so any
 * surface can reuse them without instantiating the bridge.
 */

import type { CompactResult } from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";
import type {
  CommandDefinition,
  DaemonInfo,
  DaemonMetrics,
  GitCommitResult,
  GitDiffResult,
  GitStatusResult,
  HistoryEntry,
  PluginInfo,
  SkillInfo,
  ToolInfo,
} from "../types.js";

export function renderTools(
  tools: ToolInfo[],
  count: number | undefined,
  fmt: ChannelFormatter,
): string {
  const total = count ?? tools.length;
  if (total === 0) return "No tools registered.";

  const groups: Record<string, ToolInfo[]> = {};
  for (const t of tools) {
    const type = t.type || "other";
    if (!groups[type]) groups[type] = [];
    groups[type].push(t);
  }

  let out = `🔧 ${fmt.bold("Registered Tools")} (${total})\n\n`;
  for (const [type, items] of Object.entries(groups)) {
    out += `── ${type} (${items.length}) ──\n`;
    for (const t of items) {
      const desc = t.description
        ? t.description.length > 60
          ? t.description.slice(0, 60) + "…"
          : t.description
        : "";
      out += `• ${fmt.code(t.name)}  ${desc}\n`;
    }
    out += "\n";
  }
  return fmt.truncate(out.trimEnd());
}

export function renderSkills(
  skills: SkillInfo[],
  count: number | undefined,
  fmt: ChannelFormatter,
): string {
  const total = count ?? skills.length;
  if (total === 0) return "No skills loaded.";
  let out = `📚 ${fmt.bold("Loaded Skills")} (${total})\n\n`;
  for (const s of skills) {
    const originTag = s.origin ? ` · ${s.origin}` : "";
    out += `• ${fmt.code(s.name)} [${s.source}${originTag}]\n`;
    if (s.description) {
      out += `  ${s.description}\n`;
    }
  }
  return fmt.truncate(out.trimEnd());
}

export function renderPlugins(
  plugins: PluginInfo[],
  count: number | undefined,
  fmt: ChannelFormatter,
): string {
  const total = count ?? plugins.length;
  if (total === 0) return "No plugins installed.";
  let out = `🧩 ${fmt.bold("Installed Plugins")} (${total})\n\n`;
  for (const p of plugins) {
    const ver = p.version ? ` v${p.version}` : "";
    const features: string[] = [];
    if (p.has_tools) features.push("tools");
    if (p.has_skills) features.push("skills");
    if (p.has_mcp) features.push("mcp");
    const featureStr = features.length > 0 ? ` (${features.join(", ")})` : "";
    out += `• ${fmt.code(p.name + ver)} [${p.source}]${featureStr}\n`;
    if (p.description) {
      out += `  ${p.description}\n`;
    }
  }
  return fmt.truncate(out.trimEnd());
}

export function renderCompact(
  result: CompactResult,
  fmt: ChannelFormatter,
): string {
  const pct =
    result.tokens_before > 0
      ? ((result.tokens_saved / result.tokens_before) * 100).toFixed(0)
      : "0";
  return (
    `🗜️ ${fmt.bold("Context Compacted")}\n\n` +
    `Before  ${result.tokens_before.toLocaleString()} tokens\n` +
    `After   ${result.tokens_after.toLocaleString()} tokens\n` +
    `Saved   ${result.tokens_saved.toLocaleString()} tokens (${pct}%)\n` +
    `Summary ${result.summary_tokens.toLocaleString()} tokens`
  );
}

export function renderGitStatus(
  result: GitStatusResult,
  fmt: ChannelFormatter,
): string {
  const branch = result.branch ?? "(detached)";
  let out = `📂 ${fmt.bold("Git Status")}\n\nBranch: ${fmt.code(branch)}\n`;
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

export function renderGitDiff(
  result: GitDiffResult,
  fmt: ChannelFormatter,
): string {
  if (!result.diff || result.diff.trim() === "") return "No changes.";
  return fmt.truncate(
    `📝 ${fmt.bold("Git Diff")}\n\n${fmt.codeBlock(result.diff, "diff")}`,
  );
}

export function renderGitCommit(
  result: GitCommitResult,
  fmt: ChannelFormatter,
): string {
  return (
    `✅ ${fmt.bold("Committed")}\n\n` +
    `Hash: ${fmt.code(result.hash)}\n` +
    `Message: ${result.message}`
  );
}

export function renderHistory(
  entries: HistoryEntry[],
  fmt: ChannelFormatter,
): string {
  if (!entries || entries.length === 0) return "No conversation history.";
  let out = `📜 ${fmt.bold("Recent Conversation")} (${entries.length})\n\n`;
  for (const e of entries) {
    const role = e.role === "user" ? "👤" : "🤖";
    const text = e.text.length > 100 ? e.text.slice(0, 100) + "…" : e.text;
    out += `${role} ${text}\n\n`;
  }
  return fmt.truncate(out.trimEnd());
}

export function renderHelp(
  registry: Record<string, CommandDefinition>,
  fmt: ChannelFormatter,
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

  let out = `📖 ${fmt.bold("Available Commands")}\n\n`;
  for (const [group, cmds] of Object.entries(groups)) {
    out += `${fmt.bold(group)}\n`;
    for (const cmd of cmds) {
      const def = registry[cmd];
      if (def) {
        out += `  ${fmt.code(cmd)} — ${def.usage ?? def.description}\n`;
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
      out += `  ${fmt.code(cmd)} — ${def.usage ?? def.description}\n`;
    }
  }
  return out.trimEnd();
}

export function renderStatus(
  connected: boolean,
  daemonInfo: DaemonInfo | null | undefined,
  metrics: DaemonMetrics | undefined,
  extra: Record<string, string> | undefined,
  fmt: ChannelFormatter,
): string {
  const connLabel = connected ? "🟢 Connected" : "🔴 Disconnected";
  let out = `⛵ ${fmt.bold("Kervan Gateway Status")}\n\n`;
  out += `Daemon connection: ${connLabel}\n`;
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

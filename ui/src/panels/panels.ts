/**
 * Management-panel models (#1239, successor of `panels.js` #726):
 * Memory, Cron, MCP servers, Background Tasks, Conversation History.
 *
 * Each builder turns one wire row into the exact display strings the
 * legacy renderers produced; the Solid components render them as
 * text. RPCs: `memoryList`, `cronList`, `listMcpServers`,
 * `mcpRefresh {server}`, `taskList`, `taskStop {task_id}`, and the
 * history tail (`talkTail` via the host's tail callback).
 */
import { asArray, asRecord, displayOf, numOf, textOf } from "./model";

export interface MemoryEntry {
  id?: unknown;
  content?: unknown;
  text?: unknown;
  category?: unknown;
}

export interface CronJob {
  id?: unknown;
  name?: unknown;
  schedule?: unknown;
  enabled?: unknown;
  prompt?: unknown;
}

export interface McpRuntime {
  state?: unknown;
  tool_count?: unknown;
  restarts?: unknown;
  reason?: unknown;
}

export interface McpServer {
  name?: unknown;
  server_type?: unknown;
  source?: unknown;
  command?: unknown;
  args?: unknown;
  url?: unknown;
  disabled?: unknown;
  runtime?: McpRuntime;
}

export interface BackgroundTask {
  id?: unknown;
  description?: unknown;
  status?: unknown;
}

export interface MemoryRowModel {
  text: string;
  idLine: string;
}

export function memoryRowModel(memory: MemoryEntry): MemoryRowModel {
  const id = textOf(memory.id);
  const category = textOf(memory.category);
  return {
    text: textOf(memory.content, textOf(memory.text)),
    idLine: id + (category ? " \u00B7 " + category : ""),
  };
}

export interface CronRowModel {
  name: string;
  schedule: string;
  enabled: boolean;
  promptPreview: string;
}

export function cronRowModel(job: CronJob): CronRowModel {
  return {
    name: textOf(job.name, textOf(job.id)),
    schedule: textOf(job.schedule),
    enabled: Boolean(job.enabled),
    promptPreview: textOf(job.prompt).slice(0, 60),
  };
}

/** MCP runtime-state dot colour, as a CSS var (legacy `mcpStateColor`). */
export function mcpStateColor(state: unknown): string {
  if (state === "ready") return "var(--green)";
  if (state === "connecting") return "var(--accent)";
  if (state === "failed" || state === "disconnected") return "var(--red)";
  return "var(--text-dim)";
}

export interface McpRowModel {
  name: string;
  serverType: string;
  source: string;
  color: string;
  /** Command line (or URL), ellipsized at 60 chars; empty when neither. */
  target: string;
  /** `state — N tools — R restarts — reason`, whichever parts exist. */
  meta: string;
}

export function mcpRowModel(server: McpServer): McpRowModel {
  const rt = asRecord(server.runtime) ?? ({} as McpRuntime);
  const state = textOf(rt.state) || null;
  const color = state
    ? mcpStateColor(state)
    : server.disabled
      ? "var(--text-dim)"
      : "var(--green)";
  const cmd = textOf(server.command)
    ? (
        textOf(server.command) +
        " " +
        asArray(server.args)
          .map((arg) => displayOf(arg))
          .join(" ")
      ).trim()
    : "";
  const target = cmd || textOf(server.url);
  const meta: string[] = [];
  if (state) meta.push(state);
  if (rt.tool_count) meta.push(numOf(rt.tool_count) + " tools");
  if (rt.restarts) meta.push(numOf(rt.restarts) + " restarts");
  if (rt.reason) meta.push(displayOf(rt.reason));
  return {
    name: textOf(server.name),
    serverType: textOf(server.server_type),
    source: textOf(server.source),
    color,
    target: target.length > 60 ? target.slice(0, 60) + "\u2026" : target,
    meta: meta.join(" \u2014 "),
  };
}

export type TaskStatusTone = "running" | "failed" | "other";

export interface TaskRowModel {
  description: string;
  id: string;
  status: string;
  tone: TaskStatusTone;
  canStop: boolean;
}

export function taskRowModel(task: BackgroundTask): TaskRowModel {
  const status = textOf(task.status, "unknown");
  return {
    description: textOf(task.description, textOf(task.id)),
    id: textOf(task.id),
    status,
    tone:
      status === "running"
        ? "running"
        : status === "failed"
          ? "failed"
          : "other",
    canStop: status === "running",
  };
}

export function taskStatusColor(tone: TaskStatusTone): string {
  if (tone === "running") return "var(--green)";
  if (tone === "failed") return "var(--red)";
  return "var(--text-dim)";
}

/** History count input: legacy `parseInt(...) || 50` semantics. */
export function historyCount(raw: unknown): number {
  const n = parseInt(displayOf(raw), 10);
  return n || 50;
}

export const MCP_RELIST_MS = 2000;

/** Status line while an MCP refresh (single server or all) is in flight. */
export function mcpRefreshStatus(name: string | null | undefined): string {
  return name
    ? "Refreshing " + name + "\u2026"
    : "Refreshing all servers\u2026";
}

// --- Reply normalizers (unknown wire data -> typed rows) ---

function listRowsOf<T>(data: unknown, key: string): T[] {
  const record = asRecord(data);
  const rows = record ? asArray(record[key]) : asArray(data);
  return rows.filter((row): row is T => asRecord(row) !== null);
}

export function memoriesOf(data: unknown): MemoryEntry[] {
  return listRowsOf<MemoryEntry>(data, "memories");
}

export function cronJobsOf(data: unknown): CronJob[] {
  return listRowsOf<CronJob>(data, "jobs");
}

export function mcpServersOf(data: unknown): McpServer[] {
  const record = asRecord(data);
  return asArray(record?.servers).filter(
    (s): s is McpServer => asRecord(s) !== null,
  );
}

export function tasksOf(data: unknown): BackgroundTask[] {
  return listRowsOf<BackgroundTask>(data, "tasks");
}

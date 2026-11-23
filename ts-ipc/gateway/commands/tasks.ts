import type { IpcClient } from "../../client.js";
import type {
  BackgroundTaskPayload,
  TaskListResult,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";

export type TaskRpcClient = Pick<IpcClient, "request">;

export function formatTasksMarkdown(
  tasks: BackgroundTaskPayload[],
  fmt: ChannelFormatter,
): string {
  if (tasks.length === 0) return "No background tasks.";
  let out = `📋 ${fmt.bold("Background Tasks")} (${tasks.length})\n\n`;
  for (const t of tasks) {
    // BgTaskStatus is externally tagged on the wire: "Running" |
    // "Completed" | { Failed: msg } | "Aborted".
    const statusStr =
      typeof t.status === "string" ? t.status : `Failed: ${t.status.Failed}`;
    out += `• ${fmt.code(t.id)} [${statusStr}]: ${t.description}\n`;
  }
  return fmt.truncate(out.trimEnd());
}

export async function handleGatewayTasks(
  client: TaskRpcClient,
  fmt: ChannelFormatter,
): Promise<string> {
  const res = await client.request<TaskListResult>("taskList");
  const tasks = res?.tasks ?? [];
  return formatTasksMarkdown(tasks, fmt);
}

async function createTask(
  client: TaskRpcClient,
  fmt: ChannelFormatter,
  description: string,
): Promise<string> {
  const result = await client.request<{ task_id: string }>("taskCreate", {
    description,
    prompt: description,
  });
  return `🚀 ${fmt.bold("Task Created")}\n\nID: ${fmt.code(result.task_id)}`;
}

async function formatTaskStatus(
  client: TaskRpcClient,
  fmt: ChannelFormatter,
  taskId: string,
): Promise<string> {
  const t = await client.request<BackgroundTaskPayload>("taskStatus", {
    task_id: taskId,
  });
  const statusStr =
    typeof t.status === "string" ? t.status : `Failed: ${t.status.Failed}`;
  let out = `📋 ${fmt.bold(`Task ${t.id}`)}\n`;
  out += `Status: ${statusStr}\n`;
  out += `Description: ${t.description}`;
  if (t.completed_at) out += `\nCompleted: ${t.completed_at}`;
  return out;
}

export async function handleGatewayTaskStop(
  taskId: string,
  client: TaskRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const id = taskId.trim();
  if (!id) {
    return formatError(
      "Missing argument",
      `Usage: ${fmt.code("/task_stop <id>")}`,
    );
  }
  const result = await client.request<{ stopped: boolean }>("taskStop", {
    task_id: id,
  });
  return result?.stopped
    ? `⏹️ ${fmt.bold("Task Stopped")}\n\nID: ${fmt.code(id)}`
    : `⚠️ Task ${id} was not running or not found.`;
}

export async function handleGatewayTask(
  args: string,
  client: TaskRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const trimmed = args.trim();
  if (!trimmed) {
    return formatError(
      "Missing argument",
      `Usage: ${fmt.code("/task <description> | /task run|list|status|stop")}`,
    );
  }
  const tokens = trimmed.split(/\s+/);
  const sub = tokens[0].toLowerCase();

  // Read subcommands (parity with the CLI's run|list|status|stop). Without
  // these, `/task list` fell through to taskCreate and silently created a
  // background task described "list". Multi-word text keeps creating so a
  // description like "stop watching logs" still becomes a task.
  if (sub === "list" && tokens.length === 1) {
    return handleGatewayTasks(client, fmt);
  }
  if (sub === "status") {
    const id = tokens[1];
    if (!id) {
      return formatError(
        "Missing argument",
        `Usage: ${fmt.code("/task status <id>")}`,
      );
    }
    if (tokens.length === 2) return formatTaskStatus(client, fmt, id);
  }
  if (sub === "run") {
    const desc = tokens
      .slice(1)
      .join(" ")
      .replace(/^["']|["']$/g, "");
    if (!desc) {
      return formatError(
        "Missing argument",
        `Usage: ${fmt.code('/task run "description"')}`,
      );
    }
    return createTask(client, fmt, desc);
  }
  if (sub === "stop" && tokens.length <= 2) {
    if (tokens.length === 1) {
      return formatError(
        "Missing argument",
        `Usage: ${fmt.code("/task stop <task-id>")}`,
      );
    }
    return handleGatewayTaskStop(tokens[1], client, fmt, formatError);
  }
  return createTask(client, fmt, trimmed);
}

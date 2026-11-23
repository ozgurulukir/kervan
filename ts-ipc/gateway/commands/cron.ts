import type { IpcClient } from "../../client.js";
import type {
  CronAddResult,
  CronJobPayload,
  CronListResult,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";

export type CronRpcClient = Pick<IpcClient, "request">;

export function formatCronListMarkdown(
  crons: CronJobPayload[],
  fmt: ChannelFormatter,
): string {
  if (crons.length === 0) return "No cron jobs configured.";
  let out = `⏰ ${fmt.bold("Scheduled Cron Jobs")} (${crons.length})\n\n`;
  for (const c of crons) {
    const state = c.enabled ? "🟢 active" : "⏸️ paused";
    out += `• ${fmt.bold(c.name)} (${fmt.code(c.id)})\n`;
    out += `  Schedule: ${fmt.code(c.schedule)} [${state}]\n`;
    out += `  Prompt: ${c.prompt}\n`;
    if (c.last_run) out += `  Last run: ${c.last_run}\n`;
    out += "\n";
  }
  return fmt.truncate(out.trimEnd());
}

export async function handleGatewayCron(
  args: string,
  client: CronRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const parts = args.trim().split(/\s+/).filter(Boolean);
  const sub = parts[0]?.toLowerCase();

  if (!sub || sub === "list") {
    // Wire shape is { jobs, count } (scm_cron_list) — the old `crons`
    // read here made gateway /cron list always render "No cron jobs
    // configured."
    const res = await client.request<CronListResult>("cronList");
    const crons = res?.jobs ?? [];
    return formatCronListMarkdown(crons, fmt);
  }

  if (sub === "add") {
    // /cron add "job name" "every 1h" <prompt>
    const match = args.match(/add\s+"([^"]+)"\s+"([^"]+)"\s+(.+)/i);
    if (!match) {
      return formatError(
        "Invalid arguments",
        `Usage: ${fmt.code('/cron add "job name" "every 1h" <prompt>')}`,
      );
    }
    const result = await client.request<CronAddResult>("cronAdd", {
      name: match[1],
      schedule: match[2],
      prompt: match[3],
    });
    return (
      `✅ ${fmt.bold("Cron Job Created")}\n\n` +
      `ID: ${fmt.code(result.job.id)}\n` +
      `Name: ${result.job.name}\n` +
      `Schedule: ${fmt.code(result.job.schedule)}`
    );
  }

  if (sub === "remove" || sub === "rm") {
    const id = parts[1];
    if (!id) {
      return formatError(
        "Missing job ID",
        `Usage: ${fmt.code("/cron remove <id>")}`,
      );
    }
    const res = await client.request<{ removed: boolean }>("cronRemove", {
      id,
    });
    return res?.removed
      ? `🗑️ ${fmt.bold("Cron Job Removed")}\n\nID: ${id}`
      : `⚠️ Cron job ${id} not found.`;
  }

  if (sub === "toggle") {
    const id = parts[1];
    if (!id) {
      return formatError(
        "Missing job ID",
        `Usage: ${fmt.code("/cron toggle <id>")}`,
      );
    }
    const res = await client.request<{
      id: string;
      enabled: boolean;
    }>("cronToggle", { id });
    const state = res.enabled ? "enabled" : "paused";
    return `⏰ ${fmt.bold("Cron Job Toggled")}\n\nID: ${id} is now ${state}.`;
  }

  return (
    `⏰ ${fmt.bold("Cron Commands")}\n\n` +
    `• ${fmt.code("/cron list")} — list scheduled jobs\n` +
    `• ${fmt.code('/cron add "name" "every 1h" prompt')} — schedule a job\n` +
    `• ${fmt.code("/cron toggle <id>")} — enable/pause a job\n` +
    `• ${fmt.code("/cron remove <id>")} — delete a job`
  );
}

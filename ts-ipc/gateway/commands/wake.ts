import type { IpcClient } from "../../client.js";
import type {
  WakeListResult,
  WakeStatusResult,
  WakeSubscriptionPayload,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";

export type WakeRpcClient = Pick<IpcClient, "request">;

export function formatWakeListMarkdown(
  subs: WakeSubscriptionPayload[],
  fmt: ChannelFormatter,
): string {
  if (subs.length === 0) return "No wake subscriptions configured.";
  let out = `⚡ ${fmt.bold("Wake Subscriptions")} (${subs.length})\n\n`;
  for (const s of subs) {
    const state = s.enabled ? "🟢 active" : "⏸️ paused";
    out += `• ${fmt.bold(s.name)} (${fmt.code(s.id)})\n`;
    out += `  Events: ${fmt.code(s.event_pattern)} [${state}]\n`;
    out += `  Prompt: ${s.prompt}\n`;
    if (s.last_fired) out += `  Last fired: ${s.last_fired}\n`;
    out += "\n";
  }
  return fmt.truncate(out.trimEnd());
}

export async function handleGatewayWake(
  args: string,
  client: WakeRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const parts = args.trim().split(/\s+/).filter(Boolean);
  const sub = parts[0]?.toLowerCase();

  if (!sub || sub === "list") {
    const res = await client.request<WakeListResult>("wakeList");
    const subs = res?.subscriptions ?? [];
    return formatWakeListMarkdown(subs, fmt);
  }

  if (sub === "history" || sub === "status") {
    const res = await client.request<WakeStatusResult>("wakeStatus");
    const history = res?.history ?? [];
    let out = `⚡ ${fmt.bold("Wake History")} (fired ${res?.fired_total ?? 0}, skipped ${res?.skipped_total ?? 0})\n\n`;
    if (history.length === 0) {
      out += "No wake activity yet.";
    }
    for (const h of history.slice(-15).reverse()) {
      const icon = h.action === "fired" ? "✅" : "⏭️";
      out += `${icon} ${fmt.bold(h.subscription)} ${fmt.code(`[${h.event_kind}]`)}\n`;
      const detail = h.result ?? h.detail;
      if (detail) {
        out += `  ${detail.slice(0, 120)}\n`;
      }
    }
    return fmt.truncate(out.trimEnd());
  }

  if (sub === "remove" || sub === "rm") {
    const id = parts[1];
    if (!id) {
      return formatError(
        "Missing subscription ID",
        `Usage: ${fmt.code("/wake remove <id>")}`,
      );
    }
    const res = await client.request<{ removed: boolean }>("wakeRemove", {
      id,
    });
    return res?.removed
      ? `🗑️ ${fmt.bold("Wake Subscription Removed")}\n\nID: ${id}`
      : `⚠️ Wake subscription ${id} not found.`;
  }

  if (sub === "toggle") {
    const id = parts[1];
    if (!id) {
      return formatError(
        "Missing subscription ID",
        `Usage: ${fmt.code("/wake toggle <id>")}`,
      );
    }
    const res = await client.request<{ enabled: boolean }>("wakeToggle", {
      id,
    });
    const state = res.enabled ? "enabled" : "paused";
    return `⚡ ${fmt.bold("Wake Subscription Toggled")}\n\nID: ${id} is now ${state}.`;
  }

  return (
    `⚡ ${fmt.bold("Wake Commands")}\n\n` +
    `• ${fmt.code("/wake list")} — list event subscriptions\n` +
    `• ${fmt.code("/wake history")} — recent fired/skipped wakes\n` +
    `• ${fmt.code("/wake toggle <id>")} — enable/pause a subscription\n` +
    `• ${fmt.code("/wake remove <id>")} — delete a subscription\n\n` +
    `Create subscriptions from the agent via WakeTool, e.g. event patterns: team.completed, task.completed, artifact.created, cron.job_finished`
  );
}

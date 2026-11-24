import type { IpcClient } from "../../client.js";
import type {
  MemoryAddResult,
  MemoryClearResult,
  MemoryListResult,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";

export type MemoryRpcClient = Pick<IpcClient, "request">;

export async function handleGatewayMemory(
  args: string,
  client: MemoryRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const parts = args.trim().split(/\s+/).filter(Boolean);
  const sub = parts[0]?.toLowerCase();

  if (!sub || sub === "list") {
    // Wire shape is { memories, count } (scm_memory_list) — the old
    // `entries` read made gateway /memory list always render empty.
    const res = await client.request<MemoryListResult>("memoryList");
    const entries = res?.memories ?? [];
    if (entries.length === 0) return "No long-term memories stored.";
    let out = `🧠 ${fmt.bold("Long-Term Memory")} (${entries.length})\n\n`;
    for (const m of entries) {
      out += `• [${m.category}] ${fmt.code(m.id)}: ${m.content}\n`;
    }
    return fmt.truncate(out.trimEnd());
  }

  if (sub === "add") {
    const content = parts.slice(1).join(" ").trim();
    if (!content) {
      return formatError(
        "Missing content",
        `Usage: ${fmt.code("/memory add <text>")}`,
      );
    }
    // Wire shape is { memory: entry, created } (scm_memory_add) — the
    // old `res.id` read printed "ID: undefined".
    const res = await client.request<MemoryAddResult>("memoryAdd", {
      content,
      category: "general",
    });
    return `🧠 ${fmt.bold("Memory Stored")}\n\nID: ${fmt.code(res?.memory?.id ?? "unknown")}`;
  }

  if (sub === "delete" || sub === "rm") {
    const id = parts[1];
    if (!id) {
      return formatError(
        "Missing ID",
        `Usage: ${fmt.code("/memory delete <id>")}`,
      );
    }
    const res = await client.request<{ deleted: boolean }>("memoryDelete", {
      id,
    });
    return res?.deleted
      ? `🗑️ ${fmt.bold("Memory Deleted")}\n\nID: ${id}`
      : `⚠️ Memory ${id} not found.`;
  }

  if (sub === "clear") {
    // Wire shape is { cleared: count } (scm_memory_clear) — a number, so
    // truthiness treated a successful clear of an empty store (0) as
    // failure.
    const res = await client.request<MemoryClearResult>("memoryClear");
    return `🗑️ ${fmt.bold("All Memories Cleared")} (${res?.cleared ?? 0})`;
  }

  if (sub === "stats") {
    const res = await client.request<Record<string, unknown>>("memoryStats");
    return (
      `🧠 ${fmt.bold("Memory Stats")}\n\n` +
      fmt.codeBlock(JSON.stringify(res, null, 2), "json")
    );
  }

  return (
    `🧠 ${fmt.bold("Memory Commands")}\n\n` +
    `• ${fmt.code("/memory list")} — list memories\n` +
    `• ${fmt.code("/memory add <text>")} — add a memory\n` +
    `• ${fmt.code("/memory delete <id>")} — delete by ID\n` +
    `• ${fmt.code("/memory stats")} — memory statistics\n` +
    `• ${fmt.code("/memory clear")} — clear all memories`
  );
}

export async function handleGatewayRate(
  args: string,
  client: MemoryRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const rating = args.trim().toLowerCase();
  if (!["good", "bad", "neutral"].includes(rating)) {
    return formatError(
      "Invalid rating",
      `Expected ${fmt.code("good")}, ${fmt.code("bad")}, or ${fmt.code("neutral")}.`,
    );
  }
  await client.request("evolution.rateTrajectory", { rating });
  return `⭐ Rating ${fmt.bold(rating)} recorded. Thank you!`;
}

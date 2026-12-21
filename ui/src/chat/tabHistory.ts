/**
 * Tab history replay (#736, #662, #765, #739).
 *
 * Replies are keyed to the requesting tab by `tailQueue` (FIFO purposes), an
 * `auto` replay only fills an empty transcript, and a reply for a background
 * tab is parked on that tab (`pendingTail`) so activation writes it into the
 * right transcript. Everything here operates on the owning `ChatTab`, never a
 * page-global active element, which is what makes the regression testable.
 */
import { makeId } from "./ids";
import { toolLabel } from "./toolCards";
import type {
  AssistantBlock,
  ChatTab,
  HistoryMessage,
  TalkTailData,
  OutgoingFrame,
  ToolRef,
} from "./types";

export type TailAction = "none" | "drop" | "replay" | "inline";

export type TailSender = (tab: ChatTab, frame: OutgoingFrame) => boolean;

export function historyTailAction(
  purpose: string,
  containerEmpty: boolean,
): "replay" | "drop" | "inline" {
  return containerEmpty ? "replay" : purpose === "auto" ? "drop" : "inline";
}

export function forgetTailRequest(
  tab: Pick<ChatTab, "tailQueue">,
  msg: { method?: unknown },
): void {
  if (msg.method === "talkTail") tab.tailQueue.shift();
}

export function retireTailRequest(
  tab: Pick<ChatTab, "tailQueue">,
  purpose: string,
): void {
  const index = tab.tailQueue.indexOf(purpose);
  if (index >= 0) tab.tailQueue.splice(index, 1);
  else tab.tailQueue.shift();
}

export function requestTail(
  tab: ChatTab,
  purpose: string,
  count: number,
  sender: TailSender,
): boolean {
  if (!tab.connected) return false;
  tab.tailQueue.push(purpose);
  return sender(tab, {
    action: "rpc",
    method: "talkTail",
    params: { count },
  });
}

export function askForTail(
  tab: ChatTab,
  purpose: string,
  sender: TailSender,
): boolean {
  if (!(tab.msgCount > 0) || tab.rows.length > 0) return false;
  return requestTail(tab, purpose, 100, sender);
}

function tailToolBlock(tool: ToolRef | string): AssistantBlock {
  const name = toolLabel(tool);
  const detail =
    typeof tool === "object" && tool && typeof tool.detail === "string"
      ? tool.detail
      : undefined;
  return {
    kind: "tool",
    id: makeId("tool"),
    card: {
      toolUseId: makeId("history-tool"),
      name,
      input: {},
      status: "ok",
      detail,
    },
  };
}

function tailAssistantBlocks(
  message: HistoryMessage,
  loop: { n: number },
): AssistantBlock[] {
  const blocks: AssistantBlock[] = [];
  const tools = Array.isArray(message.tools) ? message.tools : [];
  if (tools.length) {
    loop.n += 1;
    blocks.push({
      kind: "loop",
      id: makeId("loop"),
      loop: loop.n,
      toolCount: tools.length,
    });
    for (const tool of tools) blocks.push(tailToolBlock(tool));
  }
  const text = (message.text ?? "").trim();
  if (text) blocks.push({ kind: "text", id: makeId("text"), text });
  return blocks;
}

function replayTail(tab: ChatTab, messages: HistoryMessage[]): void {
  tab.trimmed = false;
  const loop = { n: 0 };
  for (const message of messages) {
    const text = (message.text ?? "").trim();
    if (message.role === "user") {
      if (!text) continue;
      loop.n = 0;
      tab.rows.push({ kind: "user", id: makeId("user"), text });
    } else if (message.role === "assistant") {
      const blocks = tailAssistantBlocks(message, loop);
      if (blocks.length)
        tab.rows.push({
          kind: "assistant",
          id: makeId("assistant"),
          blocks,
        });
    }
  }
}

export function handleTabTalkTail(
  msg: { data?: TalkTailData },
  tab: ChatTab,
  purpose: string,
): TailAction {
  const data: TalkTailData = msg.data ?? {};
  const messages = Array.isArray(data.messages) ? data.messages : [];
  if (!messages.length) return "none";
  const action = historyTailAction(purpose, tab.rows.length === 0);
  if (action === "drop") return "drop";
  if (action === "replay") {
    replayTail(tab, messages);
    return "replay";
  }
  tab.rows.push({
    kind: "history",
    id: makeId("history"),
    count: data.count,
    total: data.total,
    messages,
  });
  return "inline";
}

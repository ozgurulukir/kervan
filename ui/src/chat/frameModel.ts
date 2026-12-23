/** Structural helpers shared by stream and frame handlers. */
import { tokenCountLabel } from "./format";
import { makeId } from "./ids";
import { capTranscriptFor } from "./turnState";
import type {
  AssistantBlock,
  ChatRow,
  ChatTab,
  PermissionCardState,
  SystemRowIcon,
  ToolCardState,
  TrustCardState,
} from "./types";

export function assistantRow(tab: ChatTab, create = true): ChatRow | null {
  if (tab.currentAssistantId) {
    const existing = tab.rows.find(
      (row) => row.id === tab.currentAssistantId && row.kind === "assistant",
    );
    if (existing) return existing;
  }
  if (!create) return null;
  const row: ChatRow = {
    kind: "assistant",
    id: makeId("assistant"),
    blocks: [],
  };
  tab.rows.push(row);
  tab.currentAssistantId = row.id;
  capTranscriptFor(tab);
  return row;
}

export function assistantBlocks(tab: ChatTab): AssistantBlock[] {
  const row = assistantRow(tab);
  return row && row.kind === "assistant" ? row.blocks : [];
}

const SYSTEM_ICON_PREFIXES: ReadonlyArray<readonly [string, SystemRowIcon]> = [
  ["\u{1F5DC}\uFE0F", "compact"],
  ["\u{1F5DC}", "compact"],
  ["\u26A0\uFE0F", "warning"],
  ["\u26A0", "warning"],
  ["\u26D4\uFE0F", "error"],
  ["\u26D4", "error"],
  ["\u{1F6E1}\uFE0F", "shield"],
  ["\u{1F6E1}", "shield"],
  ["\u231B\uFE0F", "clock"],
  ["\u231B", "clock"],
  ["\u2139\uFE0F", "info"],
  ["\u2139", "info"],
];

function stripSystemPrefix(
  text: string,
  explicitIcon?: SystemRowIcon,
): { text: string; icon?: SystemRowIcon } {
  if (explicitIcon) return { text, icon: explicitIcon };
  for (const [prefix, icon] of SYSTEM_ICON_PREFIXES) {
    if (text.startsWith(prefix)) {
      return { text: text.slice(prefix.length).trimStart(), icon };
    }
  }
  return { text };
}

export function addSystemRow(
  tab: ChatTab,
  text: string,
  icon?: SystemRowIcon,
): string {
  const id = makeId("system");
  const normalized = stripSystemPrefix(text, icon);
  tab.rows.push(
    normalized.icon
      ? { kind: "system", id, text: normalized.text, icon: normalized.icon }
      : { kind: "system", id, text: normalized.text },
  );
  capTranscriptFor(tab);
  return id;
}

export function appendUserRow(
  tab: ChatTab,
  text: string,
  extra: { images?: string[]; docs?: string[] } = {},
): string {
  const id = makeId("user");
  tab.rows.push({
    kind: "user",
    id,
    text,
    images: extra.images,
    docs: extra.docs,
  });
  capTranscriptFor(tab);
  return id;
}

export function appendTextChunk(tab: ChatTab, content: string): void {
  const blocks = assistantBlocks(tab);
  const last = blocks[blocks.length - 1];
  if (last && last.kind === "text" && last.streaming) {
    last.text += content;
  } else {
    blocks.push({
      kind: "text",
      id: makeId("text"),
      text: content,
      streaming: true,
    });
  }
  tab.currentText += content;
}

export function appendThinkingChunk(tab: ChatTab, content: string): void {
  const blocks = assistantBlocks(tab);
  let target: AssistantBlock | undefined;
  for (let i = blocks.length - 1; i >= 0; i--) {
    if (blocks[i]?.kind === "thinking") {
      target = blocks[i];
      break;
    }
  }
  if (!target || target.kind !== "thinking") {
    target = {
      kind: "thinking",
      id: makeId("thinking"),
      text: "",
      active: true,
    };
    blocks.push(target);
  }
  if (target.kind === "thinking") {
    target.text += content;
    target.active = true;
  }
  tab.thinkingText += content;
}

export function endThinking(tab: ChatTab): void {
  if (!tab.thinkingText) return;
  for (const row of tab.rows) {
    if (row.kind !== "assistant") continue;
    for (const block of row.blocks) {
      if (block.kind === "thinking" && block.active) block.active = false;
    }
  }
  tab.thinkingText = "";
}

export function flushStreamingBlocks(tab: ChatTab): void {
  for (const row of tab.rows) {
    if (row.kind !== "assistant") continue;
    for (const block of row.blocks) {
      if (block.kind === "text" && block.streaming) block.streaming = false;
      if (block.kind === "thinking" && block.active) block.active = false;
    }
  }
}

export function findToolCard(
  tab: ChatTab,
  toolUseId: string,
): ToolCardState | null {
  for (const row of tab.rows) {
    if (row.kind !== "assistant") continue;
    for (const block of row.blocks) {
      if (block.kind === "tool" && block.card.toolUseId === toolUseId)
        return block.card;
    }
  }
  return null;
}

export function addToolUseBlock(tab: ChatTab, card: ToolCardState): void {
  const blocks = assistantBlocks(tab);
  blocks.push({ kind: "tool", id: makeId("tool"), card });
  tab.pendingTools[card.toolUseId] = card;
  capTranscriptFor(tab);
}

export function addPermissionBlock(
  tab: ChatTab,
  card: PermissionCardState,
): void {
  const blocks = assistantBlocks(tab);
  blocks.push({ kind: "permission", id: makeId("permission"), card });
  if (card.decision === undefined) tab.pendingPromptCount += 1;
  capTranscriptFor(tab);
}

export function addTrustBlock(tab: ChatTab, card: TrustCardState): void {
  let removedPending = 0;
  for (const row of tab.rows) {
    if (row.kind !== "assistant") continue;
    const nextBlocks = row.blocks.filter((block) => {
      if (block.kind === "trust" && block.card.key === card.key) {
        if (block.card.decided === undefined) removedPending += 1;
        return false;
      }
      return true;
    });
    if (nextBlocks.length !== row.blocks.length) row.blocks = nextBlocks;
  }
  if (removedPending > 0) {
    tab.pendingPromptCount = Math.max(
      0,
      tab.pendingPromptCount - removedPending,
    );
  }
  const blocks = assistantBlocks(tab);
  blocks.push({ kind: "trust", id: makeId("trust"), card });
  if (card.decided === undefined) tab.pendingPromptCount += 1;
  capTranscriptFor(tab);
}

export function trustCardKey(data: Record<string, unknown>): string {
  return String(data.path_sha256 || data.canonical_path || data.cwd || "");
}

export function compactDoneText(data: Record<string, unknown>): string {
  return (
    "Compacted: " +
    tokenCountLabel(data.tokens_before) +
    " \u2192 " +
    tokenCountLabel(data.tokens_after) +
    " tokens"
  );
}

export function compactErrorText(message: unknown): string {
  const msg = typeof message === "string" ? message.trim() : "";
  return msg && msg !== "Compaction failed"
    ? `Compaction failed: ${msg}`
    : "Compaction failed";
}

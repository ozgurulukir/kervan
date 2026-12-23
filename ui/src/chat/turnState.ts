/**
 * Per-tab turn lifecycle helpers (#726, #725, #741) migrated from `turnState.js`.
 *
 * All helpers mutate the owning tab (a reactive store draft in the controller)
 * or return a decision the caller applies, so a background tab's refusal never
 * touches the shared composer on another tab's behalf.
 */
import { trimTranscriptRows } from "./tabStore";
import type { ChatRow, ChatTab, ToolCardState } from "./types";

export function markUserRowUnsent(row: ChatRow, message: string): void {
  if (row.kind !== "user") return;
  row.unsentReason = "\u26A0 Not sent \u2014 " + (message || "refused");
}

/** Keep the operator's new draft first; the refused prompt goes below it (#741). */
export function mergeComposer(draft: string, refused: string): string {
  const kept = typeof draft === "string" ? draft.trim() : "";
  if (!kept) return refused;
  if (!refused) return draft;
  return kept + "\n\n" + refused;
}

/** The composer is shared per page; swap drafts on tab activation (#741). */
export function switchDraft(
  from: { draft?: string } | null | undefined,
  to: { draft?: string } | null | undefined,
  text: string,
): string | null {
  if (from === to) return null;
  if (from) from.draft = text;
  return to?.draft || "";
}

/** A closed tab's unsent text joins the taking-over tab's draft. */
export function inheritDraft(
  to: { draft?: string } | null | undefined,
  text: string,
): void {
  if (!to || !text) return;
  if (to.draft && to.draft.trim() === text.trim()) return;
  to.draft = mergeComposer(to.draft ?? "", text);
}

export function updateToolCard(
  card: ToolCardState,
  patch: Partial<ToolCardState>,
): void {
  Object.assign(card, patch);
}

function assistantBlocksContainPending(row: ChatRow): boolean {
  if (row.kind !== "assistant") return false;
  return row.blocks.some(
    (block) => block.kind === "tool" && block.card.status === "running",
  );
}

export function countPendingPrompts(rows: readonly ChatRow[]): number {
  let count = 0;
  for (const row of rows) {
    if (row.kind !== "assistant") continue;
    for (const block of row.blocks) {
      if (
        (block.kind === "permission" && block.card.decision === undefined) ||
        (block.kind === "trust" && block.card.decided === undefined)
      ) {
        count += 1;
      }
    }
  }
  return count;
}

export function capTranscriptFor(tab: ChatTab, limit?: number): number {
  const keep = new Set<string>();
  if (tab.currentAssistantId) keep.add(tab.currentAssistantId);
  for (const row of tab.rows) {
    if (assistantBlocksContainPending(row)) keep.add(row.id);
    if (row.kind === "assistant") {
      for (const block of row.blocks) {
        if (block.kind === "tool" && block.card.status === "running") {
          keep.add(row.id);
          break;
        }
      }
    }
  }
  const result = trimTranscriptRows(tab.rows, limit, keep);
  if (result.removed > 0) {
    tab.rows = result.rows;
    tab.trimmed = true;
    tab.pendingPromptCount = countPendingPrompts(result.rows);
  }
  return result.removed;
}

export function retirePendingTools(tab: ChatTab, label: string): void {
  for (const card of Object.values(tab.pendingTools)) {
    card.status = "retired";
    card.retiredLabel = label;
  }
  for (const row of tab.rows) {
    if (row.kind !== "assistant") continue;
    for (const block of row.blocks) {
      if (block.kind === "tool" && block.card.status === "running") {
        block.card.status = "retired";
        block.card.retiredLabel = label;
      }
    }
  }
  tab.pendingTools = {};
}

export function resetTurnState(tab: ChatTab, label?: string): void {
  tab.currentText = "";
  tab.thinkingText = "";
  tab.isStreaming = false;
  tab.toolCount = 0;
  tab.loopNum = 0;
  tab.loopToolCount = 0;
  tab.lastStreamType = "";
  tab.currentAssistantId = null;
  tab.pendingUserRowId = null;
  tab.queryStartTime = 0;
  if (label) retirePendingTools(tab, label);
  for (const row of tab.rows) {
    if (row.kind !== "assistant") continue;
    for (const block of row.blocks) {
      if (block.kind === "text") block.streaming = false;
      if (block.kind === "thinking") block.active = false;
    }
  }
}

export interface ReleaseDecision {
  notice: string;
  status: string;
  busy: boolean;
  restoreText: string | null;
  parked: boolean;
  noticeWhileActive: boolean;
}

/**
 * Release a turn the daemon never started (#725/#741). Returns what the caller
 * must restore/announce; a background tab parks its prompt instead of writing
 * into the shared composer.
 */
export function releaseUnstartedTurn(
  tab: ChatTab,
  isActive: boolean,
  message: string | undefined,
  turnStillRunning: boolean,
): ReleaseDecision {
  const reason = message || "Submit refused";
  const refused = typeof tab.submitText === "string" ? tab.submitText : "";
  tab.submitText = "";
  tab.queryStartTime = turnStillRunning ? Date.now() : 0;
  tab.currentText = "";
  tab.isStreaming = false;
  if (tab.pendingUserRowId) {
    const row = tab.rows.find((item) => item.id === tab.pendingUserRowId);
    if (row) markUserRowUnsent(row, reason);
    tab.pendingUserRowId = null;
  }
  const lost = tab.attachmentsRefused
    ? " \u2014 attachments were not kept"
    : "";
  tab.attachmentsRefused = false;
  const hint = turnStillRunning ? " \u2014 abort it to send this" : "";
  if (!isActive) {
    tab.refusedText = refused || tab.refusedText;
    tab.submitNotice = reason + lost + hint;
    return {
      notice: reason + lost + hint,
      status: reason,
      busy: Boolean(turnStillRunning),
      restoreText: null,
      parked: true,
      noticeWhileActive: false,
    };
  }
  return {
    notice: "\u26A0 Not sent \u2014 " + reason + hint + lost,
    status: reason,
    busy: Boolean(turnStillRunning),
    restoreText: refused || null,
    parked: false,
    noticeWhileActive: true,
  };
}

/** Hand back a prompt a background tab's refusal parked (#741). */
export function restoreParkedRefusal(tab: ChatTab): string | null {
  if (!tab.refusedText) return null;
  const parked = tab.refusedText;
  tab.refusedText = "";
  return parked;
}

export interface ClearDecision {
  ok: boolean;
  notice?: string;
  status?: string;
}

export function clearTranscript(tab: ChatTab): ClearDecision {
  if (tab.queryStartTime > 0) {
    return {
      ok: false,
      notice: "\u26A0 A turn is running \u2014 abort it before clearing",
      status: "A turn is running \u2014 abort it before clearing",
    };
  }
  retirePendingTools(tab, "Cleared");
  tab.rows = [];
  tab.pendingPromptCount = 0;
  tab.currentAssistantId = null;
  tab.pendingUserRowId = null;
  tab.trimmed = false;
  tab.currentText = "";
  tab.thinkingText = "";
  tab.isStreaming = false;
  return { ok: true };
}

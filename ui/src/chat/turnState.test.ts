import { describe, expect, it } from "vitest";
import { emptyTab } from "./controllerRuntime";
import { addPermissionBlock, addTrustBlock } from "./frameModel";
import type { ToolCardState } from "./types";
import {
  capTranscriptFor,
  clearTranscript,
  countPendingPrompts,
  inheritDraft,
  markUserRowUnsent,
  mergeComposer,
  releaseUnstartedTurn,
  resetTurnState,
  restoreParkedRefusal,
  retirePendingTools,
  switchDraft,
} from "./turnState";

describe("turnState helpers", () => {
  it("merges composer drafts and swaps per-tab drafts", () => {
    expect(mergeComposer("", "refused")).toBe("refused");
    expect(mergeComposer("new draft", "refused")).toBe("new draft\n\nrefused");
    expect(mergeComposer("keep", "")).toBe("keep");
    const a = { draft: "A" };
    const b = { draft: "B" };
    expect(switchDraft(a, b, "typed")).toBe("B");
    expect(a.draft).toBe("typed");
    expect(switchDraft(a, a, "typed")).toBeNull();
    inheritDraft(b, "extra");
    expect(b.draft).toBe("B\n\nextra");
    inheritDraft(b, "B\n\nextra");
    expect(b.draft).toBe("B\n\nextra");
  });

  it("marks optimistic rows unsent and restores parked refusals", () => {
    const tab = emptyTab("/w");
    const id = "u1";
    tab.rows.push({ kind: "user", id, text: "hi" });
    markUserRowUnsent(tab.rows[0]!, "busy");
    expect(tab.rows[0]?.kind === "user" && tab.rows[0].unsentReason).toBe(
      "\u26A0 Not sent \u2014 busy",
    );
    tab.refusedText = "parked";
    expect(restoreParkedRefusal(tab)).toBe("parked");
    expect(restoreParkedRefusal(tab)).toBeNull();
  });

  it("retires pending tools and resets turn fields", () => {
    const tab = emptyTab("/w");
    const card: ToolCardState = {
      toolUseId: "t1",
      name: "Shell",
      input: {},
      status: "running",
    };
    tab.rows.push({
      kind: "assistant",
      id: "a1",
      blocks: [{ kind: "tool", id: "b1", card }],
    });
    tab.pendingTools.t1 = card;
    retirePendingTools(tab, "Aborted");
    expect(card.status).toBe("retired");
    expect(card.retiredLabel).toBe("Aborted");
    expect(tab.pendingTools).toEqual({});
    tab.currentText = "abc";
    tab.isStreaming = true;
    tab.loopNum = 2;
    tab.queryStartTime = 123;
    resetTurnState(tab);
    expect(tab.currentText).toBe("");
    expect(tab.isStreaming).toBe(false);
    expect(tab.loopNum).toBe(0);
    expect(tab.queryStartTime).toBe(0);
  });

  it("releases an unstarted turn into the active composer or parks it", () => {
    const tab = emptyTab("/w");
    tab.rows.push({ kind: "user", id: "u1", text: "hello" });
    tab.pendingUserRowId = "u1";
    tab.submitText = "hello";
    tab.draft = "typed meanwhile";
    tab.attachmentsRefused = true;
    const decision = releaseUnstartedTurn(tab, true, "busy", true);
    expect(decision.notice).toContain("Not sent");
    expect(decision.notice).toContain("attachments were not kept");
    expect(decision.restoreText).toBe("hello");
    expect(decision.busy).toBe(true);
    expect(tab.pendingUserRowId).toBeNull();
    expect(tab.rows[0]?.kind === "user" && tab.rows[0].unsentReason).toContain(
      "busy",
    );

    const bg = emptyTab("/w");
    bg.submitText = "refused";
    const parked = releaseUnstartedTurn(bg, false, "refused", false);
    expect(parked.parked).toBe(true);
    expect(parked.restoreText).toBeNull();
    expect(bg.refusedText).toBe("refused");
    expect(bg.submitNotice).toBe("refused");
  });

  it("refuses to clear a running turn and clears otherwise", () => {
    const tab = emptyTab("/w");
    tab.queryStartTime = 5;
    expect(clearTranscript(tab).ok).toBe(false);
    tab.queryStartTime = 0;
    tab.rows.push({ kind: "user", id: "u1", text: "hi" });
    expect(clearTranscript(tab)).toEqual({ ok: true });
    expect(tab.rows).toEqual([]);
    expect(tab.pendingPromptCount).toBe(0);
  });

  it("tracks pendingPromptCount across add, trust replacement, trim, and clear", () => {
    const tab = emptyTab("/w");
    expect(tab.pendingPromptCount).toBe(0);

    addPermissionBlock(tab, {
      toolUseId: "p1",
      toolName: "Shell",
      input: {},
    });
    expect(tab.pendingPromptCount).toBe(1);

    addTrustBlock(tab, {
      key: "k1",
      canonicalPath: "/w",
      sha256: "abc",
    });
    expect(tab.pendingPromptCount).toBe(2);

    // Replacing an undecided trust card with the same key keeps the count stable.
    addTrustBlock(tab, {
      key: "k1",
      canonicalPath: "/w",
      sha256: "def",
    });
    expect(tab.pendingPromptCount).toBe(2);

    // Replacing a decided trust card with an undecided one increments the count.
    for (const row of tab.rows) {
      if (row.kind !== "assistant") continue;
      for (const block of row.blocks) {
        if (block.kind === "trust" && block.card.key === "k1") {
          block.card.decided = "full";
          tab.pendingPromptCount -= 1;
        }
      }
    }
    expect(tab.pendingPromptCount).toBe(1);
    addTrustBlock(tab, {
      key: "k1",
      canonicalPath: "/w",
      sha256: "ghi",
    });
    expect(tab.pendingPromptCount).toBe(2);

    // Trimming rows that own pending prompts recomputes pendingPromptCount.
    tab.currentAssistantId = null;
    tab.rows.push({ kind: "user", id: "u1", text: "keep" });
    expect(capTranscriptFor(tab, 1)).toBe(1);
    expect(tab.pendingPromptCount).toBe(0);
    expect(countPendingPrompts(tab.rows)).toBe(0);

    // Clearing resets pendingPromptCount to 0.
    addPermissionBlock(tab, {
      toolUseId: "p2",
      toolName: "Read",
      input: {},
    });
    expect(tab.pendingPromptCount).toBe(1);
    expect(clearTranscript(tab)).toEqual({ ok: true });
    expect(tab.pendingPromptCount).toBe(0);
  });

  it("keeps pendingPromptCount accurate when addTrustBlock triggers trimming", () => {
    const tab = emptyTab("/w");
    addTrustBlock(tab, {
      key: "k1",
      canonicalPath: "/w",
      sha256: "old",
    });
    expect(tab.pendingPromptCount).toBe(1);

    // Force assistantBlocks(tab) inside addTrustBlock to allocate and trim the old row.
    tab.currentAssistantId = null;
    for (let i = 0; i < 300; i++) {
      tab.rows.push({ kind: "user", id: `u${i}`, text: `msg ${i}` });
    }
    addTrustBlock(tab, {
      key: "k1",
      canonicalPath: "/w",
      sha256: "new",
    });
    expect(tab.pendingPromptCount).toBe(1);
    expect(countPendingPrompts(tab.rows)).toBe(1);
  });
});

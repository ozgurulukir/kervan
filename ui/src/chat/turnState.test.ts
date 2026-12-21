import { describe, expect, it } from "vitest";
import { emptyTab } from "./controllerRuntime";
import type { ToolCardState } from "./types";
import {
  clearTranscript,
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
  });
});

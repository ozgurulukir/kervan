import { describe, expect, it } from "vitest";
import { emptyTab } from "./controllerRuntime";
import {
  askForTail,
  forgetTailRequest,
  handleTabTalkTail,
  historyTailAction,
  requestTail,
  retireTailRequest,
} from "./tabHistory";

describe("tabHistory", () => {
  it("chooses replay/drop/inline from purpose and container emptiness", () => {
    expect(historyTailAction("auto", true)).toBe("replay");
    expect(historyTailAction("auto", false)).toBe("drop");
    expect(historyTailAction("explicit", false)).toBe("inline");
    expect(historyTailAction("panel", false)).toBe("inline");
  });

  it("keeps FIFO purposes and lets a panel retire only its own request", () => {
    const tab = emptyTab("/w");
    tab.connected = true;
    const sent: unknown[] = [];
    const sender = (_tab: unknown, frame: unknown) => {
      sent.push(frame);
      return true;
    };
    expect(requestTail(tab, "auto", 100, sender as never)).toBe(true);
    expect(requestTail(tab, "panel", 50, sender as never)).toBe(true);
    expect(tab.tailQueue).toEqual(["auto", "panel"]);
    retireTailRequest(tab, "panel");
    expect(tab.tailQueue).toEqual(["auto"]);
    forgetTailRequest(tab, { method: "talkTail" });
    expect(tab.tailQueue).toEqual([]);
    expect(sent).toEqual([
      { action: "rpc", method: "talkTail", params: { count: 100 } },
      { action: "rpc", method: "talkTail", params: { count: 50 } },
    ]);
  });

  it("only asks for a tail when the tab has messages and an empty window", () => {
    const tab = emptyTab("/w");
    tab.connected = true;
    const sender = () => true;
    expect(askForTail(tab, "auto", sender)).toBe(false);
    tab.msgCount = 3;
    expect(askForTail(tab, "auto", sender)).toBe(true);
    tab.tailQueue = [];
    tab.rows.push({ kind: "user", id: "u", text: "hello" });
    expect(askForTail(tab, "auto", sender)).toBe(false);
  });

  it("replays a parked tail once into an empty transcript with structured tools", () => {
    const tab = emptyTab("/w");
    const action = handleTabTalkTail(
      {
        data: {
          count: 2,
          total: 2,
          messages: [
            { role: "user", text: "hello" },
            {
              role: "assistant",
              text: "done",
              tools: [{ name: "Shell", detail: "ls -la" }],
            },
          ],
        },
      },
      tab,
      "auto",
    );
    expect(action).toBe("replay");
    expect(tab.rows.map((row) => row.kind)).toEqual(["user", "assistant"]);
    const assistant = tab.rows[1];
    expect(assistant?.kind === "assistant" && assistant.blocks).toHaveLength(3);
    const toolBlock =
      assistant?.kind === "assistant" ? assistant.blocks[1] : undefined;
    expect(toolBlock?.kind === "tool" && toolBlock.card.name).toBe("Shell");
    expect(toolBlock?.kind === "tool" && toolBlock.card.detail).toBe("ls -la");
  });

  it("drops auto replays into populated tabs and appends explicit history structurally", () => {
    const tab = emptyTab("/w");
    tab.rows.push({ kind: "user", id: "u", text: "existing" });
    const payload = {
      data: {
        count: "<img src=x onerror=alert(1)>",
        total: 7,
        messages: [{ role: "user", text: "earlier" }],
      },
    };
    expect(handleTabTalkTail(payload, tab, "auto")).toBe("drop");
    expect(tab.rows).toHaveLength(1);
    expect(handleTabTalkTail(payload, tab, "explicit")).toBe("inline");
    const history = tab.rows[1];
    expect(history?.kind).toBe("history");
    if (history?.kind === "history") {
      expect(history.count).toBe("<img src=x onerror=alert(1)>");
    }
  });
});

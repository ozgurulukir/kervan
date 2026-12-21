import { describe, expect, it } from "vitest";
import {
  feedEmptyText,
  feedFilter,
  feedFilterActive,
  feedFilterState,
  feedKindMatch,
  feedMatch,
  feedPass,
  feedQuery,
  feedSig,
  feedToneMatch,
  feedView,
} from "./feedFilter";
import type { FeedEvent } from "./types";

const ev = (over: Partial<FeedEvent>): FeedEvent => ({
  ts: "2026-01-01T00:00:00Z",
  kind: "task.completed",
  ...over,
});

describe("feedQuery / feedMatch", () => {
  it("trims and lowercases the query", () => {
    expect(feedQuery("  MAIL ")).toBe("mail");
    expect(feedQuery(null)).toBe("");
  });

  it("matches kind, agent, node, correlation and summary fields", () => {
    const row = ev({
      kind: "mailbox.delivered",
      agent: "worker-1",
      node: "urn:kervan:node:abc",
      correlation_id: "corr-9",
      reason: "quota",
    });
    expect(feedMatch(row, "mailbox")).toBe(true);
    // feedMatch takes a normalised query (feedQuery); case-free via it.
    expect(feedMatch(row, feedQuery("WORKER"))).toBe(true);
    expect(feedMatch(row, "corr-9")).toBe(true);
    expect(feedMatch(row, "quota")).toBe(true);
    expect(feedMatch(row, "absent")).toBe(false);
    expect(feedMatch(row, "")).toBe(true);
    expect(feedMatch(null, "x")).toBe(false);
  });

  it("probes literally — query metacharacters are not regex", () => {
    const row = ev({ kind: "a.b" });
    expect(feedMatch(row, "a.b")).toBe(true);
    expect(feedMatch(ev({ kind: "acb" }), "a.b")).toBe(false);
  });
});

describe("feedKindMatch / feedToneMatch", () => {
  it("treats trailing .* as a prefix family, else exact (case-insensitive)", () => {
    expect(
      feedKindMatch(ev({ kind: "fixture.run.end" }), "fixture.run.*"),
    ).toBe(true);
    expect(feedKindMatch(ev({ kind: "fixture.runx" }), "fixture.run.*")).toBe(
      false,
    );
    expect(
      feedKindMatch(ev({ kind: "MAILBOX.DELIVERED" }), "mailbox.delivered"),
    ).toBe(true);
    expect(
      feedKindMatch(ev({ kind: "mailbox.other" }), "mailbox.delivered"),
    ).toBe(false);
    expect(feedKindMatch(ev({}), "")).toBe(true);
  });

  it("tones by the row's own feedTone (ok:false counts as error)", () => {
    const row = ev({ kind: "dispatch.remote", ok: false });
    expect(feedToneMatch(row, "error")).toBe(true);
    expect(feedToneMatch(row, "warn")).toBe(false);
    expect(feedToneMatch(ev({ kind: "fixture.run.skip" }), "warn")).toBe(true);
  });
});

describe("filter state + pass + view", () => {
  it("normalises bare-string and object filters, sanitising tone", () => {
    expect(feedFilterState(" Mail ")).toEqual({
      q: "mail",
      kind: "",
      tone: "",
    });
    expect(feedFilterState({ tone: "bogus" })).toEqual({
      q: "",
      kind: "",
      tone: "",
    });
    expect(feedFilterState({ tone: "ERROR" }).tone).toBe("error");
    expect(feedFilterActive("")).toBe(false);
    expect(feedFilterActive({ kind: "mailbox.*" })).toBe(true);
  });

  it("ANDs text, kind and tone (tier-1 composition)", () => {
    const rows = [
      ev({ kind: "mailbox.delivered", correlation_id: "1" }),
      ev({ kind: "mailbox.escalation", correlation_id: "2" }),
      ev({ kind: "task.completed", correlation_id: "3" }),
    ];
    const f = { q: "mailbox", kind: "mailbox.*", tone: "warn" };
    expect(rows.filter((r) => feedPass(r, f))).toEqual([rows[1]]);
  });

  it("returns the input array itself when unconstrained (identity)", () => {
    const rows = [ev({}), ev({})];
    expect(feedFilter(rows, "")).toBe(rows);
    expect(feedFilter(rows, { q: "  " })).toBe(rows);
  });

  it("filters the whole window before capping, then reverses", () => {
    const rows: FeedEvent[] = [];
    for (let i = 0; i < 250; i++) {
      rows.push(
        ev({ kind: "task.completed", correlation_id: "c" + i, ts: "t" + i }),
      );
    }
    rows.push(ev({ kind: "mailbox.delivered", correlation_id: "needle" }));
    const view = feedView(rows, "needle");
    expect(view).toHaveLength(1);
    expect(view[0].correlation_id).toBe("needle");
    const all = feedView(rows, "");
    expect(all).toHaveLength(200);
    expect(all[0].correlation_id).toBe("needle"); // newest (last pushed) first
  });
});

describe("feedEmptyText / feedSig", () => {
  it("words the empty state without echoing the query", () => {
    expect(feedEmptyText(2, 0, "custom")).toBe("");
    expect(feedEmptyText(0, 3, "custom")).toBe("3 of 3 rows hidden by filter");
    expect(feedEmptyText(0, 1, "custom")).toBe("1 of 1 row hidden by filter");
    expect(feedEmptyText(0, 0, "custom")).toBe("custom");
    expect(feedEmptyText(0, 0, null)).toBe("No fleet events yet.");
  });

  it("signature changes with query and hidden count", () => {
    const view = [ev({ ts: "t9" })];
    const base = feedSig(view, "", 0);
    expect(feedSig(view, "", 0)).toBe(base);
    expect(feedSig(view, "mail", 0)).not.toBe(base);
    expect(feedSig(view, "", 5)).not.toBe(base);
    expect(feedSig([], "", 0)).toContain(":|0");
  });
});

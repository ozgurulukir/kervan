import { describe, expect, it } from "vitest";
import {
  feedKey,
  feedSummary,
  feedTime,
  feedTone,
  feedTrustBadge,
  mergeFeedRows,
  nodeBadge,
  wakeAge,
} from "./feed";

describe("feedTone", () => {
  it("follows the verdict: ok:false is an error whatever the kind", () => {
    expect(feedTone({ ok: false, kind: "dispatch.remote" })).toBe("error");
    expect(feedTone({ ok: false, kind: "task.completed" })).toBe("error");
  });

  it("tones trust kinds by polarity", () => {
    expect(feedTone({ kind: "trust.granted" })).toBe("accent");
    expect(feedTone({ kind: "trust.revoked" })).toBe("error");
    expect(feedTone({ kind: "trust.blocked" })).toBe("error");
    expect(feedTone({ kind: "trust.prompted" })).toBe("warn");
    expect(feedTone({ kind: "workspace.untrusted" })).toBe("warn");
  });

  it("tones by kind substrings with an ok default", () => {
    expect(feedTone({ kind: "fixture.run.skip" })).toBe("warn");
    expect(feedTone({ kind: "task.failed" })).toBe("error");
    expect(feedTone({ kind: "deploy.crash" })).toBe("error");
    expect(feedTone({ kind: "disk.warn" })).toBe("warn");
    expect(feedTone({ kind: "mailbox.escalation" })).toBe("warn");
    expect(feedTone({ kind: "session.wake" })).toBe("accent");
    expect(feedTone({ kind: "mailbox.delivered" })).toBe("info");
    expect(feedTone({ kind: "something.else" })).toBe("ok");
    expect(feedTone(null)).toBe("ok");
    expect(feedTone({})).toBe("ok");
  });
});

describe("feedTrustBadge", () => {
  it("names the workspace path, scope, via and reason", () => {
    const b = feedTrustBadge({
      kind: "trust.granted",
      canonical_path: "/work/proj",
      scope: "workspace",
      via: "dialog",
    });
    expect(b?.tooltip).toBe("/work/proj · scope=workspace · via=dialog");
    expect(b?.icon.length).toBeGreaterThan(0);
  });

  it("falls back to the kind when no bits are present", () => {
    expect(feedTrustBadge({ kind: "trust.revoked" })?.tooltip).toBe(
      "trust.revoked",
    );
    expect(
      feedTrustBadge({ kind: "trust.blocked", reason: "denied" })?.tooltip,
    ).toBe("reason=denied");
  });

  it("returns null for non-trust kinds", () => {
    expect(feedTrustBadge({ kind: "task.completed" })).toBeNull();
    expect(feedTrustBadge(null)).toBeNull();
  });
});

describe("nodeBadge / feedTime / wakeAge", () => {
  it("strips the URN prefix before slicing to 8 chars", () => {
    expect(nodeBadge("urn:kervan:node:abcdef1234567890")).toBe("abcdef12");
    expect(nodeBadge("abcdef1234567890")).toBe("abcdef12");
    expect(nodeBadge(null)).toBe("");
    expect(nodeBadge(undefined)).toBe("");
  });

  it("renders invalid timestamps as the raw value or em-dash", () => {
    expect(feedTime("not-a-date")).toBe("not-a-date");
    expect(feedTime(undefined)).toBe("—");
    // Parity: new Date(null) is the epoch, a valid time string.
    expect(feedTime(null)).toMatch(/\d{1,2}:\d{2}:\d{2}/);
  });

  it("buckets wake ages and rejects invalid input", () => {
    const now = Date.now();
    expect(wakeAge(new Date(now - 5000).toISOString())).toBe("5s ago");
    expect(wakeAge(new Date(now - 120_000).toISOString())).toBe("2m ago");
    expect(wakeAge(new Date(now - 7_200_000).toISOString())).toBe("2h ago");
    expect(wakeAge(new Date(now - 172_800_000).toISOString())).toBe("2d ago");
    expect(wakeAge("junk")).toBeNull();
  });
});

describe("feedSummary / feedKey / mergeFeedRows", () => {
  it("drops framing keys and joins extras", () => {
    expect(
      feedSummary({
        ts: "t",
        kind: "k",
        node: "n",
        correlation_id: "c",
        agent: "a1",
        ok: true,
      }),
    ).toBe("agent=a1 ok=true");
    expect(feedSummary({ ts: "t", kind: "k" })).toBe("—");
  });

  it("keys by ts+kind+correlation, with a content fallback", () => {
    const ev = { ts: "t1", kind: "k", correlation_id: "c1" };
    expect(feedKey(ev)).toBe(feedKey({ ...ev }));
    expect(feedKey(ev)).not.toBe(feedKey({ ...ev, correlation_id: "c2" }));
    expect(feedKey({ line: "junk" })).toBe('{"line":"junk"}');
  });

  it("unions windows, dedupes the overlap and caps newest-first input", () => {
    const a = { ts: "1", kind: "k", correlation_id: "a" };
    const b = { ts: "2", kind: "k", correlation_id: "b" };
    const c = { ts: "3", kind: "k", correlation_id: "c" };
    expect(mergeFeedRows([a, b], [b, c], 10)).toEqual([a, b, c]);
    expect(mergeFeedRows([a, b, c], [], 2)).toEqual([b, c]);
    expect(mergeFeedRows(null, [a, "junk", null], 10)).toEqual([a]);
    expect(mergeFeedRows([a], undefined, 10)).toEqual([a]);
  });
});

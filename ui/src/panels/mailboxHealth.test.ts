import { describe, expect, it } from "vitest";
import {
  journalStatModels,
  mailboxFoldersOf,
  mailboxHealthOf,
  peerHealthModel,
  shouldRetireSelection,
} from "./mailboxHealth";

describe("peerHealthModel", () => {
  it("computes the depth percentage with a 100 cap", () => {
    expect(
      peerHealthModel({ alias: "alice", inboxCapacity: 10, inboxDepth: 5 }),
    ).toMatchObject({ name: "alice", percent: 50 });
    expect(
      peerHealthModel({ peer: "p1", inboxCapacity: 4, inboxDepth: 9 }),
    ).toMatchObject({ name: "p1", percent: 100 });
    expect(peerHealthModel({}).percent).toBe(0);
  });
});

describe("journalStatModels", () => {
  it("labels counters and tones drop-class vs delivered-class", () => {
    const models = journalStatModels({
      outboundDropped: 3,
      deliveredTotal: 12,
      wakesFired: 1,
    });
    const byKey = new Map(models.map((m) => [m.key, m]));
    expect(byKey.get("outboundDropped")).toMatchObject({
      label: "outbound dropped",
      value: 3,
      tone: "bad",
    });
    expect(byKey.get("deliveredTotal")?.tone).toBe("good");
    expect(byKey.get("wakesFired")?.tone).toBe("");
    expect(byKey.get("inboxDropped")?.value).toBe(0);
  });

  it("returns no rows without stats", () => {
    expect(journalStatModels(null)).toEqual([]);
    expect(journalStatModels(undefined)).toEqual([]);
  });
});

describe("mailboxHealthOf / mailboxFoldersOf", () => {
  it("rejects malformed replies", () => {
    expect(mailboxHealthOf(null)).toBeNull();
    expect(mailboxHealthOf("junk")).toBeNull();
    expect(mailboxFoldersOf({})).toBeNull();
    expect(mailboxFoldersOf(null)).toBeNull();
  });

  it("filters non-object rows", () => {
    const health = mailboxHealthOf({
      peers: [{ peer: "p" }, 42],
      journalStats: { deliveredTotal: 1 },
    });
    expect(health?.peers).toEqual([{ peer: "p" }]);
    const folders = mailboxFoldersOf({
      folders: { inbox: [{ messageId: "m" }, "x"] },
    });
    expect(folders?.inbox).toEqual([{ messageId: "m" }]);
  });
});

describe("shouldRetireSelection", () => {
  it("retires only on positive evidence the message vanished", () => {
    const folders = { inbox: [{ messageId: "m1" }] };
    expect(shouldRetireSelection(folders, "m1")).toBe(false);
    expect(shouldRetireSelection(folders, "gone")).toBe(true);
    expect(shouldRetireSelection(null, "m1")).toBe(false);
    expect(shouldRetireSelection(folders, null)).toBe(false);
  });
});

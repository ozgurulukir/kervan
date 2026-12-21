import { describe, expect, it } from "vitest";
import { mailboxDetailModel, mailboxRowModel, threadRowModel } from "./mailbox";

const MESSAGE = {
  messageId: "m1",
  from: "alice",
  to: "bob",
  type: "greet",
  createdAt: 1700000000,
  expiresAt: 1700003600,
  queuedPeer: "peer-9",
  refArtifactUrn: "urn:artifact:1",
  refArtifactHash: "abc123",
  correlationId: "corr-1",
  payload: { text: "hi bob" },
  provenance: {
    peer: "p1",
    alias: "alice",
    tier: "friend",
    attestation: "verified",
  },
};

describe("mailboxRowModel", () => {
  it("shows the via peer only in the queued folder", () => {
    expect(mailboxRowModel(MESSAGE, "queued").via).toBe("via peer-9");
    expect(mailboxRowModel(MESSAGE, "inbox").via).toBe("");
  });

  it("defaults missing endpoints", () => {
    const row = mailboxRowModel({}, "inbox");
    expect(row).toMatchObject({ from: "?", to: "?", attestation: "missing" });
  });
});

describe("mailboxDetailModel", () => {
  it("joins artifact urn and hash, and unwraps the payload", () => {
    const model = mailboxDetailModel(MESSAGE);
    expect(model.artifact).toBe("urn:artifact:1 \u00B7 hash: abc123");
    expect(model.payload).toBe("hi bob");
    expect(model.correlationId).toBe("corr-1");
    expect(model.queuedVia).toBe("peer-9");
  });

  it("leaves artifact empty without a ref urn", () => {
    expect(mailboxDetailModel({}).artifact).toBe("");
  });
});

describe("threadRowModel", () => {
  it("suppresses the payload for the message open in the detail pane", () => {
    expect(threadRowModel(MESSAGE, "m1").payload).toBeNull();
    expect(threadRowModel(MESSAGE, "other").payload).toBe("hi bob");
    expect(threadRowModel(MESSAGE, null).payload).toBe("hi bob");
  });
});

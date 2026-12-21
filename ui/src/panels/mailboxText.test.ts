import { describe, expect, it } from "vitest";
import {
  attestationClass,
  fmtSecs,
  payloadText,
  provenanceModel,
  safeAliasText,
} from "./mailboxText";

describe("safeAliasText", () => {
  it("strips format controls and falls back when nothing survives", () => {
    expect(safeAliasText("node\u200Ename")).toBe("nodename");
    expect(safeAliasText("\u202E\u200B", "fallback")).toBe("fallback");
    expect(safeAliasText("", "fallback")).toBe("fallback");
    expect(safeAliasText(null)).toBe("unknown-node");
  });

  it("truncates to 64 code points", () => {
    expect(safeAliasText("a".repeat(80))).toHaveLength(64);
  });

  it("keeps ordinary aliases untouched", () => {
    expect(safeAliasText("alice-node_1")).toBe("alice-node_1");
  });
});

describe("fmtSecs", () => {
  it("renders em-dashes for missing or invalid timestamps", () => {
    expect(fmtSecs(undefined)).toBe("\u2014");
    expect(fmtSecs(0)).toBe("\u2014");
    expect(fmtSecs(-5)).toBe("\u2014");
    expect(fmtSecs("junk")).toBe("\u2014");
  });

  it("formats a real epoch second", () => {
    expect(fmtSecs(1700000000)).not.toBe("\u2014");
  });
});

describe("attestationClass", () => {
  it("maps verified/self and invalid/unknown_peer, missing otherwise", () => {
    expect(attestationClass("verified")).toBe("verified");
    expect(attestationClass("self")).toBe("verified");
    expect(attestationClass("invalid")).toBe("invalid");
    expect(attestationClass("unknown_peer")).toBe("unknown_peer");
    expect(attestationClass("bogus")).toBe("missing");
    expect(attestationClass(undefined)).toBe("missing");
  });
});

describe("payloadText", () => {
  it("unwraps only the canonical single-key text envelope", () => {
    expect(payloadText({ payload: { text: "hello" } })).toBe("hello");
    expect(payloadText({ payload: '{"text":"world"}' })).toBe("world");
    expect(payloadText({ payload: '{"text":"x","other":1}' })).toBe(
      '{"text":"x","other":1}',
    );
    expect(payloadText({ payload: { a: 1, b: 2 } })).toBe(
      '{\n  "a": 1,\n  "b": 2\n}',
    );
  });

  it("keeps plain text and handles empty payloads", () => {
    expect(payloadText({ payload: "plain text" })).toBe("plain text");
    expect(payloadText({})).toBe("(empty payload)");
    expect(payloadText({ payload: null })).toBe("(empty payload)");
  });
});

describe("provenanceModel", () => {
  it("defaults missing provenance fields", () => {
    expect(provenanceModel({})).toEqual({
      peer: "unknown_peer",
      alias: "\u2014",
      tier: "\u2014",
      attestation: "missing",
      attestationCls: "missing",
    });
  });

  it("strips alias format controls for display", () => {
    const model = provenanceModel({
      provenance: {
        peer: "p1",
        alias: "al\u200Eice",
        tier: "friend",
        attestation: "self",
      },
    });
    expect(model.alias).toBe("alice");
    expect(model.attestationCls).toBe("verified");
  });
});

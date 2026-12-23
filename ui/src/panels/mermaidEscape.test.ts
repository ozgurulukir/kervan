import { describe, expect, it } from "vitest";
import {
  escapeMermaidId,
  escapeMermaidLabel,
  exactTextMatch,
  nodeIdMatches,
  shortLabel,
} from "./mermaidEscape";

describe("escapeMermaidId", () => {
  it("keeps alphanumerics and underscores, prefixes leading digits", () => {
    expect(escapeMermaidId("agent_1")).toBe("agent_1");
    expect(escapeMermaidId("9lives")).toBe("n_9lives");
    expect(escapeMermaidId("a-b.c:d")).toBe("a_b_c_d");
    expect(escapeMermaidId("")).toBe("node");
    expect(escapeMermaidId(undefined)).toBe("node");
  });

  it("hashes non-ASCII and punctuation-only ids stably", () => {
    const hashed = escapeMermaidId("caf\u00E9");
    expect(hashed).toMatch(/^n_[0-9a-z]+$/);
    expect(escapeMermaidId("caf\u00E9")).toBe(hashed);
    expect(escapeMermaidId("---")).toMatch(/^n_[0-9a-z]+$/);
    expect(escapeMermaidId("---")).not.toBe(escapeMermaidId("..."));
  });
});

describe("escapeMermaidLabel", () => {
  it("neutralizes quotes, brackets, pipes, and newlines", () => {
    expect(escapeMermaidLabel('a"b<c>d|e\nf')).toBe(
      "a#quot;b&lt;c&gt;d#124;e<br/>f",
    );
    expect(escapeMermaidLabel("")).toBe("");
    expect(escapeMermaidLabel(undefined)).toBe("");
  });
});

describe("shortLabel", () => {
  it("takes the last URN segment", () => {
    expect(shortLabel("urn:kervan:artifact:42")).toBe("42");
    expect(shortLabel("plain-id")).toBe("plain-id");
    expect(shortLabel("")).toBe("");
  });
});

describe("nodeIdMatches", () => {
  it("matches whole tokens, never prefixes (agent_1 vs agent_10)", () => {
    expect(nodeIdMatches("agent_1", "agent_1")).toBe(true);
    expect(nodeIdMatches("render-agent_1-2", "agent_1")).toBe(true);
    expect(nodeIdMatches("render-agent_1-123", "agent_1")).toBe(true);
    expect(nodeIdMatches("agent_1-0", "agent_1")).toBe(true);
    expect(nodeIdMatches("render-agent_10-2", "agent_1")).toBe(false);
    expect(nodeIdMatches("render-agent_1-2", "agent_10")).toBe(false);
    expect(nodeIdMatches("agent_12", "agent_1")).toBe(false);
  });

  it("requires a dash followed by one or more trailing ASCII digits", () => {
    expect(nodeIdMatches("agent_1-", "agent_1")).toBe(false);
    expect(nodeIdMatches("agent_1-2a", "agent_1")).toBe(false);
    expect(nodeIdMatches("agent_1-2-3", "agent_1")).toBe(false);
  });

  it("enforces a non-word boundary before the escaped token", () => {
    expect(nodeIdMatches("xagent_1-2", "agent_1")).toBe(false);
    expect(nodeIdMatches("_agent_1-2", "agent_1")).toBe(false);
    expect(nodeIdMatches("9agent_1-2", "agent_1")).toBe(false);
    expect(nodeIdMatches("Xagent_1-2", "agent_1")).toBe(false);
    expect(nodeIdMatches("prefix:agent_1-2", "agent_1")).toBe(true);
  });

  it("matches escaped ids with dots converted to underscores literally", () => {
    expect(nodeIdMatches("a_b-1", "a.b")).toBe(true);
    expect(nodeIdMatches("axb-1", "a.b")).toBe(false);
    expect(nodeIdMatches("a.b-1", "a.b")).toBe(false);
  });

  it("matches dash-prefixed ids without a numeric suffix", () => {
    expect(nodeIdMatches("render-agent_1", "agent_1")).toBe(true);
  });

  it("treats a preceding emoji as a non-word boundary", () => {
    expect(nodeIdMatches("😀agent_1-2", "agent_1")).toBe(true);
  });

  it("does not match when a trailing newline follows the numeric suffix", () => {
    expect(nodeIdMatches("agent_1-2\n", "agent_1")).toBe(false);
  });

  it("does not match an empty raw node id", () => {
    expect(nodeIdMatches("", "agent_1")).toBe(false);
  });
});

describe("exactTextMatch", () => {
  it("compares trimmed text against any candidate", () => {
    expect(exactTextMatch("  hello ", "hello", "bye")).toBe(true);
    expect(exactTextMatch("hello", null, undefined)).toBe(false);
    expect(exactTextMatch("", "")).toBe(true);
  });
});

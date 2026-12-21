import { describe, expect, it } from "vitest";
import { isTone, normalizeTone, safeHref } from "./tones";

describe("safeHref", () => {
  it("allows http and https (scheme case-insensitive)", () => {
    expect(safeHref("https://example.com/x")).toBe("https://example.com/x");
    expect(safeHref("http://example.com")).toBe("http://example.com");
    expect(safeHref("HTTPS://EXAMPLE.COM")).toBe("HTTPS://EXAMPLE.COM");
  });

  it("degrades every other scheme to '#'", () => {
    expect(safeHref("javascript:alert(1)")).toBe("#");
    expect(safeHref("JaVaScRiPt:alert(1)")).toBe("#");
    expect(safeHref("data:text/html,<script>")).toBe("#");
    expect(safeHref("vbscript:x")).toBe("#");
    expect(safeHref("//evil.example/x")).toBe("#");
    expect(safeHref("/relative/path")).toBe("#");
    expect(safeHref("")).toBe("#");
    expect(safeHref(null)).toBe("#");
    expect(safeHref(undefined)).toBe("#");
  });
});

describe("normalizeTone", () => {
  it("accepts known tones case-insensitively", () => {
    expect(normalizeTone("OK", "info")).toBe("ok");
    expect(normalizeTone("Warn", "info")).toBe("warn");
    expect(normalizeTone("accent", "info")).toBe("accent");
  });

  it("falls back per component for unknown/absent tones", () => {
    expect(normalizeTone("nope", "default")).toBe("default");
    expect(normalizeTone(undefined, "accent")).toBe("accent");
    expect(normalizeTone(null, "info")).toBe("info");
    expect(normalizeTone(42, "info")).toBe("info");
  });

  it("isTone guards membership", () => {
    expect(isTone("error")).toBe(true);
    expect(isTone("ERROR")).toBe(true);
    expect(isTone("running")).toBe(false);
    expect(isTone(42)).toBe(false);
  });
});

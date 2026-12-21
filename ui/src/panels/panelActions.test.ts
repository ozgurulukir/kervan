import { describe, expect, it, vi } from "vitest";
import { copyText, downloadSvg, svgFileBase } from "./panelActions";

describe("svgFileBase", () => {
  it("sanitizes a urn into a safe file base and falls back cleanly", () => {
    expect(svgFileBase("urn:kervan:artifact:42", "fallback")).toBe(
      "urn_kervan_artifact_42",
    );
    expect(svgFileBase("", "causal-graph")).toBe("causal-graph");
  });
});

describe("copyText", () => {
  it("is a no-op without a clipboard (node test env)", () => {
    const onDone = vi.fn();
    expect(() => copyText("hello", onDone)).not.toThrow();
    expect(onDone).not.toHaveBeenCalled();
  });

  it("is a no-op for empty text", () => {
    const onDone = vi.fn();
    expect(() => copyText("", onDone)).not.toThrow();
    expect(onDone).not.toHaveBeenCalled();
  });
});

describe("downloadSvg", () => {
  it("does nothing without a rendered svg", () => {
    expect(() => downloadSvg(undefined, "x.svg")).not.toThrow();
  });
});

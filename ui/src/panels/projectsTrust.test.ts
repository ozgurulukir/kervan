import { describe, expect, it } from "vitest";
import { gateOffLine, trustBadge, trustLabel } from "./projectsTrust";

describe("trustLabel", () => {
  it("labels full, read-only, and everything else", () => {
    expect(trustLabel({ trust_scope: "full" })).toBe("Full");
    expect(trustLabel({ trust_scope: "read-only" })).toBe("read-only");
    expect(trustLabel({ trust_scope: "none" })).toBe("no trust");
    expect(trustLabel({})).toBe("no trust");
  });
});

describe("trustBadge", () => {
  it("returns null for the daemon-wide off scope", () => {
    expect(trustBadge({ trust_scope: "off" })).toBeNull();
  });

  it("marks the none scope as untrusted", () => {
    expect(trustBadge({ trust_scope: "none" })).toEqual({
      label: "no trust",
      className: "proj-trust is-untrusted",
      title: "Workspace trust scope: no trust",
    });
  });

  it("keeps full and read-only chips plain", () => {
    expect(trustBadge({ trust_scope: "full" })?.className).toBe("proj-trust");
    expect(trustBadge({ trust_scope: "read-only" })?.label).toBe("read-only");
  });
});

describe("gateOffLine", () => {
  it("renders one panel-level line when any project is off", () => {
    expect(
      gateOffLine([{ trust_scope: "full" }, { trust_scope: "off" }]),
    ).toMatch(/Trust gate off/);
  });

  it("stays silent when the gate enforces trust", () => {
    expect(gateOffLine([{ trust_scope: "full" }])).toBeNull();
    expect(gateOffLine([])).toBeNull();
    expect(gateOffLine(undefined)).toBeNull();
    expect(gateOffLine(null)).toBeNull();
  });
});

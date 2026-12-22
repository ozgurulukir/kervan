import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  CLOSE_DAEMON_INCOMPATIBLE,
  CLOSE_QUIT,
  CLOSE_RESTART,
  CLOSE_SESSION_NOT_ALLOWED,
  CLOSE_TRUST_DENIED,
  CLOSE_WORKSPACE_NOT_ALLOWED,
  QUIT_REASON,
  WORKSPACE_MISSING_REASON,
  WORKSPACE_OUTSIDE_ROOTS_REASON,
  WORKSPACE_SENSITIVE_REASON,
  WORKSPACE_TRUST_CARD_REASON,
  classifyClose,
  entryFor,
  hintFor,
  labelFor,
} from "./closeCodes";

describe("close code classification", () => {
  it("keeps every terminal code distinct and in the application range", () => {
    const codes = [
      CLOSE_SESSION_NOT_ALLOWED,
      CLOSE_WORKSPACE_NOT_ALLOWED,
      CLOSE_TRUST_DENIED,
      CLOSE_DAEMON_INCOMPATIBLE,
    ];
    expect(new Set([...codes, CLOSE_QUIT]).size).toBe(codes.length + 1);
    for (const code of codes) {
      expect(code).toBeGreaterThanOrEqual(4000);
      expect(code).toBeLessThanOrEqual(4999);
    }
    expect(CLOSE_QUIT).toBe(1000);
    expect(QUIT_REASON).toMatch(/\w/);
  });

  it("classifies every server refusal code as terminal", () => {
    for (const code of [
      CLOSE_SESSION_NOT_ALLOWED,
      CLOSE_WORKSPACE_NOT_ALLOWED,
      CLOSE_TRUST_DENIED,
      CLOSE_DAEMON_INCOMPATIBLE,
    ]) {
      expect(classifyClose(code)).toBe("terminal");
      expect(hintFor(code)).not.toBe("");
    }
  });

  it("treats /quit (1000 + Quit requested) as terminal, bare 1000 as transient", () => {
    expect(classifyClose(CLOSE_QUIT, QUIT_REASON)).toBe("terminal");
    expect(labelFor(CLOSE_QUIT, QUIT_REASON)).toBe("Tab quit");
    expect(hintFor(CLOSE_QUIT, QUIT_REASON)).toMatch(/Retry/);
    expect(classifyClose(CLOSE_QUIT, "normal closure")).toBe("transient");
    expect(labelFor(CLOSE_QUIT, "normal closure")).toBe("Connection refused");
    expect(hintFor(CLOSE_QUIT, "normal closure")).toBe("");
  });

  it("keeps transient close codes retryable", () => {
    for (const code of [1000, 1006, 1012, 1013, 4000, 4402, 4406]) {
      expect(classifyClose(code)).toBe("transient");
      expect(labelFor(code)).toBe("Connection refused");
      expect(hintFor(code)).toBe("");
    }
  });

  it("selects cause-specific 4403 remediation without mislabelling legacy reasons", () => {
    const missing = entryFor(
      CLOSE_WORKSPACE_NOT_ALLOWED,
      WORKSPACE_MISSING_REASON,
    );
    expect(missing?.label).toBe("Workspace folder missing");
    expect(missing?.hint).toMatch(/Recreate or restore/);

    const outside = entryFor(
      CLOSE_WORKSPACE_NOT_ALLOWED,
      WORKSPACE_OUTSIDE_ROOTS_REASON,
    );
    expect(outside?.label).toBe("Workspace outside allowed roots");
    expect(outside?.hint).toMatch(/KERVAN_WEB_ALLOWED_ROOTS/);

    const legacy = entryFor(
      CLOSE_WORKSPACE_NOT_ALLOWED,
      "workspace-not-allowed",
    );
    expect(legacy?.label).toBe("Workspace outside allowed roots");
    expect(legacy?.hint).not.toMatch(/Recreate/);
  });
});

describe("close-code sync with the Rust gateway", () => {
  it("keeps the gateway refusal constants and restart code in sync", () => {
    const reject = readFileSync(
      fileURLToPath(
        new URL("../../../kervan-web/src/ws_reject.rs", import.meta.url),
      ),
      "utf8",
    );
    for (const [name, value] of [
      ["CLOSE_SESSION_NOT_ALLOWED", CLOSE_SESSION_NOT_ALLOWED],
      ["CLOSE_WORKSPACE_NOT_ALLOWED", CLOSE_WORKSPACE_NOT_ALLOWED],
      ["CLOSE_TRUST_DENIED", CLOSE_TRUST_DENIED],
      ["CLOSE_DAEMON_INCOMPATIBLE", CLOSE_DAEMON_INCOMPATIBLE],
      ["CLOSE_QUIT", CLOSE_QUIT],
    ] as const) {
      expect(reject).toContain(`${name}: u16 = ${value};`);
    }
    for (const [name, value] of [
      ["QUIT_REASON", QUIT_REASON],
      ["WORKSPACE_OUTSIDE_ROOTS_REASON", WORKSPACE_OUTSIDE_ROOTS_REASON],
      ["WORKSPACE_MISSING_REASON", WORKSPACE_MISSING_REASON],
      ["WORKSPACE_TRUST_CARD_REASON", WORKSPACE_TRUST_CARD_REASON],
      ["WORKSPACE_SENSITIVE_REASON", WORKSPACE_SENSITIVE_REASON],
    ] as const) {
      expect(reject).toContain(`${name}: &str = "${value}";`);
    }
    const gateway = readFileSync(
      fileURLToPath(
        new URL("../../../kervan-web/src/ws_gateway.rs", import.meta.url),
      ),
      "utf8",
    );
    expect(gateway).toContain(`RESTART_CLOSE_CODE: u16 = ${CLOSE_RESTART};`);
  });
});

import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { decideTurnError, type TurnErrorInput } from "./turnErrorDecision.js";

const base: TurnErrorInput = {
  isBusyError: false,
  turnReason: undefined,
  backstopDelivered: false,
  sessionBusy: false,
};

describe("decideTurnError (#1076)", () => {
  it("requeues a turn that never started (TurnBusyError)", () => {
    assert.equal(
      decideTurnError({ ...base, isBusyError: true, sessionBusy: true }),
      "requeue",
    );
  });

  it("suppresses terminal and watchdog errors already reported by onTurnSettled", () => {
    for (const turnReason of ["terminal", "watchdog"]) {
      assert.equal(
        decideTurnError({ ...base, turnReason }),
        "suppress",
        turnReason,
      );
    }
  });

  it("suppresses the LOST line after a backstop answer was delivered", () => {
    assert.equal(
      decideTurnError({
        ...base,
        turnReason: "backstop",
        backstopDelivered: true,
      }),
      "suppress",
    );
  });

  it("reports a backstop that delivered nothing (empty text)", () => {
    assert.equal(
      decideTurnError({ ...base, turnReason: "backstop" }),
      "error-notice",
    );
  });

  it("sends the busy notice for a session-busy refusal", () => {
    assert.equal(
      decideTurnError({ ...base, turnReason: "rpc_error", sessionBusy: true }),
      "busy-notice",
    );
  });

  it("sends exactly one error notice for everything else", () => {
    for (const turnReason of [undefined, "rpc_error", "disposed"]) {
      assert.equal(
        decideTurnError({ ...base, turnReason }),
        "error-notice",
        String(turnReason),
      );
    }
  });

  it("suppression wins over the busy notice (already told the user)", () => {
    assert.equal(
      decideTurnError({
        ...base,
        turnReason: "terminal",
        sessionBusy: true,
      }),
      "suppress",
    );
  });
});

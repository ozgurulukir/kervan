import { describe, expect, it } from "vitest";
import {
  FORM_ACK_TIMEOUT_MS,
  formFeedbackNext,
  formSubmitPayload,
  type FormFeedbackState,
} from "./form";

const pending = (id = "f1"): FormFeedbackState => ({
  id,
  phase: "pending",
  message: "",
  deadline: 10_000,
});

describe("formSubmitPayload", () => {
  it("carries the id on the envelope, never inside the stable form JSON", () => {
    expect(
      formSubmitPayload({ name: "deploy", action: "go" }, { a: 1 }, "f7"),
    ).toEqual({
      id: "f7",
      form: "deploy",
      action: "go",
      values: { a: 1 },
    });
  });

  it("defaults form and action", () => {
    expect(formSubmitPayload({}, {}, "f1")).toEqual({
      id: "f1",
      form: "form",
      action: "submit",
      values: {},
    });
  });
});

describe("formFeedbackNext", () => {
  it("ignores everything while idle", () => {
    expect(formFeedbackNext(null, { id: "f1", ok: true }, 0)).toBeNull();
  });

  it("folds pending → success with the ack message", () => {
    const next = formFeedbackNext(
      pending(),
      { id: "f1", ok: true, message: "done" },
      100,
    );
    expect(next).toEqual({ id: "f1", phase: "success", message: "done" });
  });

  it("folds pending → error on ok:false", () => {
    const next = formFeedbackNext(
      pending(),
      { id: "f1", ok: false, message: "boom" },
      100,
    );
    expect(next).toEqual({ id: "f1", phase: "error", message: "boom" });
  });

  it("ignores acks for other ids and junk, keeping the same reference", () => {
    const s = pending();
    expect(formFeedbackNext(s, { id: "other", ok: true }, 100)).toBe(s);
    expect(formFeedbackNext(s, "formAck", 100)).toBe(s);
    expect(formFeedbackNext(s, null, 100)).toBe(s);
  });

  it("lets the latest ack win — except the first error sticks", () => {
    const ok = formFeedbackNext(pending(), { id: "f1", ok: true }, 100)!;
    const thenErr = formFeedbackNext(
      ok,
      { id: "f1", ok: false, message: "late fail" },
      200,
    );
    expect(thenErr?.phase).toBe("error");
    const err = formFeedbackNext(pending(), { id: "f1", ok: false }, 100)!;
    expect(formFeedbackNext(err, { id: "f1", ok: true }, 200)).toBe(err);
  });

  it("times out a pending state past its deadline, unconditionally", () => {
    const timed = formFeedbackNext(pending(), { id: "f1", ok: true }, 10_000);
    expect(timed).toEqual({
      id: "f1",
      phase: "error",
      message: "no confirmation received (timeout)",
    });
    const before = formFeedbackNext(pending(), null, 9_999);
    expect(before?.phase).toBe("pending");
  });

  it("pins the ack deadline constant", () => {
    expect(FORM_ACK_TIMEOUT_MS).toBe(8000);
  });
});

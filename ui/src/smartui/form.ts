/**
 * Level-2 form pure contract (#1238; ported from `smartui.js`).
 *
 * A submit stamps a page-unique id, hands
 * `{id, form: {form, action, values}}` to the gateway over Transport,
 * and folds `formAck` replies into inline feedback: pending → success /
 * error, with a deadline failing the state when no ack arrives. The
 * submission itself is never retried (every forward becomes a fresh
 * agent prompt) — only the ack has a deadline. The id rides the wire
 * envelope, never inside the agent-visible `[smartui:form]` JSON.
 */

export const FORM_ACK_TIMEOUT_MS = 8000;

/** Feedback state machine value (`null` while nothing is in flight). */
export interface FormFeedbackState {
  id: string;
  phase: "pending" | "success" | "error";
  message: string;
  deadline?: number;
}

/** Pure: the correlated wire payload for one submit. */
export function formSubmitPayload(
  node: Readonly<Record<string, unknown>>,
  values: Record<string, unknown>,
  id: string,
): {
  id: string;
  form: string;
  action: string;
  values: Record<string, unknown>;
} {
  return {
    id,
    form: String(node.name ?? "form"),
    action: String(node.action ?? "submit"),
    values,
  };
}

/**
 * Pure: fold one formAck message into a submission's feedback state.
 * Latest ack for the id wins — but the first error sticks (no success
 * resurrection), acks for other ids and junk are ignored, and once past
 * the deadline a pending state fails as a timeout nothing can clear.
 */
export function formFeedbackNext(
  state: FormFeedbackState | null,
  msg: unknown,
  now: number,
): FormFeedbackState | null {
  if (!state) return state;
  if (
    state.phase === "pending" &&
    state.deadline !== undefined &&
    now >= state.deadline
  ) {
    return {
      id: state.id,
      phase: "error",
      message: "no confirmation received (timeout)",
    };
  }
  if (!msg || typeof msg !== "object") return state;
  const m = msg as Record<string, unknown>;
  if (m.id !== state.id) return state;
  if (state.phase === "error") return state;
  if (m.ok === false) {
    return {
      id: state.id,
      phase: "error",
      message: String(m.message || "submission failed"),
    };
  }
  return {
    id: state.id,
    phase: "success",
    message: String(m.message || "sent"),
  };
}

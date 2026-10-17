/**
 * SmartUI form round-trip (#159) — gateway side. The renderer posts a
 * correlated submission over the WebSocket (`action: "form"`); this handler
 * validates it, forwards the same agent-visible chat prompt the old
 * fire-and-forget path always produced, and echoes the outcome back as
 * `formAck` messages the form folds into inline feedback. Two acks per
 * submission:
 *   • "submitted" (ok) the moment the payload validates — the forward is
 *     in flight;
 *   • a terminal ack when the daemon resolves or rejects the submitMessage
 *     RPC (agent turn completed / failed).
 * The renderer folds latest-ack-wins with an ack timeout, so a dropped
 * socket or a missing bridge degrades to a visible error state instead of
 * silence.
 */

/** The agent-visible prompt prefix — byte-compatible with the old path. */
export const FORM_PROMPT_PREFIX = "[smartui:form] ";

/** Just the submit surface the handler needs — IpcClient satisfies it. */
export interface FormIpcTarget {
  request(
    method: string,
    params?: unknown,
    timeoutMs?: number,
  ): Promise<unknown>;
}

/** Just the send surface — a WebSocket satisfies it. */
export interface FormSocket {
  send(data: string): unknown;
}

export interface FormMsg {
  id?: unknown;
  form?: unknown;
}

/** Connection-scoped side channels wired by server.ts. */
export interface FormDeps {
  ipc: FormIpcTarget;
  /** Wraps the in-flight forward in the connection's pending-turn guard. */
  beginTurn(): void;
  endTurn(): void;
}

/** Validate a submission payload: { form: string, action: string,
 *  values: object }. Returns the payload as-is, or null when malformed —
 *  malformed submissions are never forwarded. */
export function parseFormSubmission(
  raw: unknown,
): Record<string, unknown> | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.form !== "string" || r.form.length === 0) return null;
  if (typeof r.action !== "string" || r.action.length === 0) return null;
  if (!r.values || typeof r.values !== "object" || Array.isArray(r.values))
    return null;
  return r;
}

/** Handle one `form` WS message. Fire-and-forget on purpose: the terminal
 *  ack arrives when the daemon settles the submitMessage RPC, which spans
 *  a whole agent turn. */
export function handleFormAction(
  deps: FormDeps,
  ws: FormSocket,
  msg: FormMsg,
): void {
  const id = typeof msg.id === "string" && msg.id.length > 0 ? msg.id : "";
  const ack = (ok: boolean, message: string): void => {
    if (!id) return; // uncorrelatable — nothing to reply to
    try {
      ws.send(JSON.stringify({ type: "formAck", id, ok, message }));
    } catch {
      /* socket closed */
    }
  };
  const form = parseFormSubmission(msg.form);
  if (!id || !form) {
    // No correlation id ⇒ nothing to fold the ack into; never forward an
    // unaccountable submission.
    ack(false, "malformed form submission");
    return;
  }
  // The correlation id rides the envelope only; the prompt is unchanged.
  const prompt = FORM_PROMPT_PREFIX + JSON.stringify(form);
  ack(true, "submitted");
  deps.beginTurn();
  void deps.ipc
    .request("submitMessage", { prompt }, 0)
    .then(() => ack(true, "agent turn completed"))
    .catch((err: unknown) =>
      ack(false, err instanceof Error ? err.message : String(err)),
    )
    .finally(() => deps.endTurn());
}

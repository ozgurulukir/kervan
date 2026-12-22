/**
 * Browser-gateway action translation for the desktop transport (#1240).
 *
 * The shared UI speaks the `kervan-web` WebSocket dialect (`{action: …}`
 * out, `{type: …}` in). Over the desktop bridge the same frames are
 * translated to direct daemon JSON-RPC here — the TS mirror of
 * `kervan-web/src/ws_actions.rs`, minus the parts that only make sense
 * behind the web gateway (RPC allowlist/param sanitization: the desktop
 * webview is the local operator UI with direct daemon IPC by design;
 * SmartUI form acks and the submit-refusal framing keep gateway shapes).
 */
import type { WireFrame } from "./types";

export type TrustChoice = "full" | "read-only" | "deny";

export interface TrustPending {
  canonicalPath: string;
  pathSha256?: string;
  reason?: string;
  remediation?: string;
  cwd: string;
  session: string;
}

/** Seam the protocol transport provides to the action handlers. */
export interface GatewayActionContext {
  requestMain(method: string, params: unknown): Promise<unknown>;
  requestControl(method: string, params: unknown): Promise<unknown>;
  emit(frame: WireFrame): void;
  trackPermission(toolUseId: string, toolName: string): void;
  takePermission(toolUseId: string): string | undefined;
  beginTurn(): void;
  endTurn(): void;
  resolveTrust(choice: TrustChoice): void;
}

export interface RpcErrorInfo {
  code?: number;
  message: string;
  data?: unknown;
}

export function rpcErrorInfo(error: unknown): RpcErrorInfo {
  if (error && typeof error === "object") {
    const record = error as Record<string, unknown>;
    return {
      code: typeof record.code === "number" ? record.code : undefined,
      message: typeof record.message === "string" ? record.message : "",
      data: record.data,
    };
  }
  return { message: error instanceof Error ? error.message : String(error) };
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function errorFrame(
  error: unknown,
  type = "error",
  fallback = "Internal error; see desktop log.",
): WireFrame {
  return { type, message: rpcErrorInfo(error).message.trim() || fallback };
}

/** Mirrors `send_submit_rejected` framing in the web gateway. */
function submitRejectedFrame(error: unknown): WireFrame {
  const info = rpcErrorInfo(error);
  const busy =
    info.code === -32001 || info.message.toLowerCase().includes("session busy");
  const message = busy
    ? "Another turn is already running in this session"
    : info.code === undefined
      ? "The desktop bridge could not reach the daemon, so the submit never arrived"
      : "The submit was refused by the daemon";
  return {
    type: "submitRejected",
    message,
    action: "submit",
    busy,
    ...(info.code !== undefined ? { code: info.code } : {}),
  };
}

const PERMISSION_DECISIONS = new Set(["allow", "allow_always", "deny"]);

/** Mirrors `derive_permission_rule`: plain identifiers only, fail closed. */
export function derivePermissionRule(toolName: string): string | undefined {
  const trimmed = toolName.trim();
  if (
    trimmed.length === 0 ||
    trimmed.length > 64 ||
    !/^[A-Za-z0-9_]+$/.test(trimmed)
  ) {
    return undefined;
  }
  return trimmed;
}

interface FormSubmission {
  form: string;
  action: string;
  values: Record<string, unknown>;
}

function parseFormSubmission(raw: unknown): FormSubmission | undefined {
  const form = asRecord(raw);
  const formName = form.form;
  const action = form.action;
  const values = form.values;
  if (
    typeof formName !== "string" ||
    formName.length === 0 ||
    typeof action !== "string" ||
    action.length === 0 ||
    !values ||
    typeof values !== "object" ||
    Array.isArray(values)
  ) {
    return undefined;
  }
  return { form: formName, action, values: values as Record<string, unknown> };
}

function formAck(id: string, ok: boolean, message: string): WireFrame {
  return { type: "formAck", id, ok, message };
}

export function handleGatewayAction(
  ctx: GatewayActionContext,
  value: Record<string, unknown>,
): void {
  const action = typeof value.action === "string" ? value.action : "";
  switch (action) {
    case "submit": {
      const prompt = typeof value.prompt === "string" ? value.prompt : "";
      const params: Record<string, unknown> = { prompt };
      if (value.attachments !== undefined)
        params.attachments = value.attachments;
      ctx.beginTurn();
      void ctx
        .requestMain("submitMessage", params)
        .then((result) => ctx.emit({ type: "submitDone", data: result }))
        .catch((error) => ctx.emit(submitRejectedFrame(error)))
        .finally(() => ctx.endTurn());
      return;
    }
    case "abort": {
      void ctx
        .requestControl("abort", null)
        .then(() => ctx.emit({ type: "abortDone" }))
        .catch((error) => ctx.emit(errorFrame(error)));
      return;
    }
    case "compact": {
      ctx.beginTurn();
      void ctx
        .requestMain("compact", null)
        .then((result) => ctx.emit({ type: "compactDone", data: result }))
        .catch((error) =>
          ctx.emit(errorFrame(error, "compactError", "Compaction failed")),
        )
        .finally(() => ctx.endTurn());
      return;
    }
    case "rpc": {
      const method = value.method;
      const params = value.params ?? null;
      if (typeof method !== "string") {
        ctx.emit({
          type: "rpcResult",
          method: "",
          data: { error: "Unsupported rpc method" },
        });
        return;
      }
      void ctx
        .requestMain(method, params)
        .then((data) => ctx.emit({ type: "rpcResult", method, data }))
        .catch((error) => ctx.emit(errorFrame(error)));
      return;
    }
    case "mailbox": {
      const method = value.method;
      const params = value.params ?? null;
      if (typeof method !== "string") {
        ctx.emit({
          type: "mailboxResult",
          method: method ?? null,
          error: "Unsupported mailbox method",
        });
        return;
      }
      void ctx
        .requestMain(method, params)
        .then((data) => ctx.emit({ type: "mailboxResult", method, data }))
        .catch((error) => ctx.emit(errorFrame(error)));
      return;
    }
    case "permission": {
      const toolUseId = value.tool_use_id;
      const decision = value.decision;
      if (
        typeof toolUseId !== "string" ||
        toolUseId.length === 0 ||
        typeof decision !== "string" ||
        !PERMISSION_DECISIONS.has(decision)
      ) {
        ctx.emit({ type: "error", message: "Malformed permission decision" });
        return;
      }
      const params: Record<string, unknown> = {
        tool_use_id: toolUseId,
        decision,
      };
      if (decision === "allow_always") {
        const toolName = ctx.takePermission(toolUseId);
        const rule = toolName ? derivePermissionRule(toolName) : undefined;
        if (!rule) {
          ctx.emit({
            type: "error",
            message:
              "No pending permission request for this tool_use_id; durable allow refused",
          });
          return;
        }
        params.rule = rule;
      } else {
        ctx.takePermission(toolUseId);
      }
      void ctx
        .requestControl("permissionResponse", params)
        .catch((error) => ctx.emit(errorFrame(error)));
      return;
    }
    case "form": {
      const id =
        typeof value.id === "string" &&
        value.id.length > 0 &&
        [...value.id].length <= 128
          ? value.id
          : "";
      const form = parseFormSubmission(value.form);
      if (!id || !form) {
        if (id) ctx.emit(formAck(id, false, "malformed form submission"));
        return;
      }
      ctx.emit(formAck(id, true, "submitted"));
      ctx.beginTurn();
      const prompt =
        "[smartui:form] " +
        JSON.stringify({
          form: form.form,
          action: form.action,
          values: form.values,
        });
      void ctx
        .requestMain("submitMessage", { prompt })
        .then(() => ctx.emit(formAck(id, true, "agent turn completed")))
        .catch((error) =>
          ctx.emit(
            formAck(id, false, rpcErrorInfo(error).message || "submit failed"),
          ),
        )
        .finally(() => ctx.endTurn());
      return;
    }
    case "data": {
      // SmartUI live-data watches are file watches owned by the web
      // gateway; the desktop bridge has no filesystem watch seam yet.
      const id = typeof value.id === "string" ? value.id : "";
      if (id) {
        ctx.emit({
          type: "data",
          id,
          op: "error",
          message: "Live data channel is not available on desktop yet",
        });
      }
      return;
    }
    case "trustDecision": {
      const choice =
        value.choice === "full"
          ? "full"
          : value.choice === "read-only"
            ? "read-only"
            : "deny";
      ctx.resolveTrust(choice);
      return;
    }
    default:
      ctx.emit({ type: "error", message: `Unknown action: ${action}` });
  }
}

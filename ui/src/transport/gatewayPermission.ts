/**
 * Permission decision validation and rule derivation for the desktop gateway
 * action bridge (`gatewayActions.ts`).
 */
import type { WireFrame } from "./types";

const PERMISSION_DECISIONS = new Set(["allow", "allow_always", "deny"]);

/** Maximum tool identifier length accepted for durable `allow_always` rules. */
const MAX_PERMISSION_TOOL_NAME_LEN = 128;

/**
 * Mirrors `derive_permission_rule`: plain identifiers including `-` (matching
 * MCP segment sanitization for `mcp__<server>__<tool>`), fail closed.
 */
export function derivePermissionRule(toolName: string): string | undefined {
  const trimmed = toolName.trim();
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_PERMISSION_TOOL_NAME_LEN ||
    !/^[A-Za-z0-9_-]+$/.test(trimmed)
  ) {
    return undefined;
  }
  return trimmed;
}

export interface PermissionActionContext {
  requestControl(method: string, params: unknown): Promise<unknown>;
  emit(frame: WireFrame): void;
  takePermission(toolUseId: string): string | undefined;
}

export function handlePermissionAction(
  ctx: PermissionActionContext,
  value: Record<string, unknown>,
  onError: (error: unknown) => WireFrame,
): void {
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
    if (!toolName) {
      ctx.emit({
        type: "error",
        message:
          "No pending permission request for this tool_use_id; durable allow refused",
      });
      return;
    }
    const rule = derivePermissionRule(toolName);
    if (!rule) {
      ctx.emit({
        type: "error",
        message:
          "Cannot save durable allow rule because the tool name is invalid or too long; durable allow refused",
      });
      return;
    }
    params.rule = rule;
  } else {
    ctx.takePermission(toolUseId);
  }
  void ctx
    .requestControl("permissionResponse", params)
    .catch((error) => ctx.emit(onError(error)));
}

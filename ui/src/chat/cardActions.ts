/** Consent-card responses (#726, #764): permission and workspace trust. */
import type { ChatRuntime } from "./controllerRuntime";

export type PermissionDecision = "allow" | "allow_always" | "deny";
export type TrustChoice = "full" | "read-only" | "deny";

function connectionOpen(runtime: ChatRuntime, cwd: string): boolean {
  return runtime.liveConnections.get(cwd)?.handle.isOpen() === true;
}

export function respondPermission(
  runtime: ChatRuntime,
  cwd: string,
  toolUseId: string,
  decision: PermissionDecision,
): boolean {
  const tab = runtime.state.tabs[cwd];
  if (!tab || tab.terminal !== null || !connectionOpen(runtime, cwd))
    return false;
  let alreadyDecided = false;
  for (const row of tab.rows) {
    if (row.kind !== "assistant") continue;
    for (const block of row.blocks) {
      if (
        block.kind === "permission" &&
        block.card.toolUseId === toolUseId &&
        block.card.decision !== undefined
      )
        alreadyDecided = true;
    }
  }
  if (alreadyDecided) return false;
  runtime.sendFrame(cwd, {
    action: "permission",
    tool_use_id: toolUseId,
    decision,
  });
  runtime.runMutation(cwd, (target) => {
    for (const row of target.rows) {
      if (row.kind !== "assistant") continue;
      for (const block of row.blocks) {
        if (
          block.kind === "permission" &&
          block.card.toolUseId === toolUseId &&
          block.card.decision === undefined
        ) {
          block.card.decision = decision;
          target.pendingPromptCount = Math.max(
            0,
            target.pendingPromptCount - 1,
          );
        }
      }
    }
  });
  return true;
}

export function respondTrust(
  runtime: ChatRuntime,
  cwd: string,
  key: string,
  choice: TrustChoice,
): boolean {
  const tab = runtime.state.tabs[cwd];
  if (!tab || tab.terminal !== null || !connectionOpen(runtime, cwd))
    return false;
  let alreadyDecided = false;
  for (const row of tab.rows) {
    if (row.kind !== "assistant") continue;
    for (const block of row.blocks) {
      if (
        block.kind === "trust" &&
        block.card.key === key &&
        block.card.decided !== undefined
      ) {
        alreadyDecided = true;
      }
    }
  }
  if (alreadyDecided) return false;
  runtime.sendFrame(cwd, { action: "trustDecision", choice });
  runtime.runMutation(cwd, (target) => {
    for (const row of target.rows) {
      if (row.kind !== "assistant") continue;
      for (const block of row.blocks) {
        if (
          block.kind === "trust" &&
          block.card.key === key &&
          block.card.decided === undefined
        ) {
          block.card.decided = choice;
          target.pendingPromptCount = Math.max(
            0,
            target.pendingPromptCount - 1,
          );
        }
      }
    }
  });
  return true;
}

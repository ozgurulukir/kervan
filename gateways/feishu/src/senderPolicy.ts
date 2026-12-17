/** Feishu sender-policy loader — injected seam for hermetic startup tests. */
import { loadConfig } from "kervan-ipc/config";

type ConfigSeam = () => {
  feishu?: { allowedUserIds?: string[]; allowAnySender?: boolean };
};

export interface FeishuSenderPolicy {
  allowedUserIds: string[];
  allowAnySender: boolean;
}

/** An unreadable config must fail closed, never widen to any sender. */
export function loadFeishuSenderPolicy(
  load: ConfigSeam = loadConfig,
): FeishuSenderPolicy {
  try {
    const cfg = load();
    return {
      allowedUserIds: cfg.feishu?.allowedUserIds ?? [],
      allowAnySender: cfg.feishu?.allowAnySender === true,
    };
  } catch {
    return { allowedUserIds: [], allowAnySender: false };
  }
}

/** Fail loud with the two explicit remedies instead of silently rejecting. */
export function requireSenderPolicy(policy: FeishuSenderPolicy): void {
  if (policy.allowAnySender || policy.allowedUserIds.length > 0) return;
  throw new Error(
    "Cannot start because feishu.allowedUserIds is empty. Set feishu.allowedUserIds to the Feishu open_ids allowed to operate the gateway, or explicitly opt in to any sender with feishu.allowAnySender=true in config.json.",
  );
}

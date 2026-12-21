/** Panel RPC initiation with parked-tab feedback (#766, #1200). */
import type { ChatRuntime } from "./controllerRuntime";
import { addSystemRow } from "./frameModel";
import type { OutgoingFrame } from "./types";

export function panelRpc(
  runtime: ChatRuntime,
  method: unknown,
  params?: unknown,
  _owner?: string,
): boolean {
  const cwd = runtime.state.activeCwd;
  const tab = cwd ? runtime.state.tabs[cwd] : undefined;
  if (!tab) return false;
  if (tab.terminal !== null) {
    runtime.setStatus("Not connected \u2014 press Retry", "error");
    runtime.runMutation(cwd, (target) =>
      addSystemRow(
        target,
        "\u26D4 " +
          String(method) +
          " needs a connection \u2014 press Retry in the sidebar to reconnect.",
      ),
    );
    return false;
  }
  const live = runtime.liveConnections.get(cwd);
  if (!live?.handle.isOpen()) return false;
  const payload: OutgoingFrame = { action: "rpc", method };
  if (params !== undefined) payload.params = params;
  runtime.sendFrame(cwd, payload);
  return true;
}

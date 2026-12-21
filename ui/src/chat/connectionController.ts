/** Connection lifecycle for the chat controller (#1237): Transport only. */
import { produce } from "solid-js/store";
import { stripTokenFromAddressBar, promptAndReauthenticate } from "./entryAuth";
import { addSystemRow } from "./frameModel";
import { handleBudgetExhausted, handleTerminalClose } from "./reconnect";
import type { ChatRuntime, LiveConnection } from "./controllerRuntime";
import type { TransportCloseInfo, TransportState, WireFrame } from "./types";

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object"
    ? (value as Record<string, unknown>)
    : {};
}

export function connectTab(runtime: ChatRuntime, cwd: string): void {
  if (!runtime.state.tabs[cwd]) return;
  runtime.closeConnection(cwd);
  runtime.runMutation(cwd, (tab) => {
    tab.terminal = null;
    tab.terminalReason = null;
    tab.reconnectAttempts = 0;
    tab.connected = false;
    tab.opened = false;
  });
  stripTokenFromAddressBar();
  if (runtime.state.activeCwd === cwd)
    runtime.setStatus("Connecting\u2026", "");
  let handle;
  try {
    handle = runtime.options.createConnection?.(cwd);
  } catch {
    handle = undefined;
  }
  if (!handle) return;
  const live: LiveConnection = {
    cwd,
    handle,
    offFrame: () => {},
    offClose: () => {},
    offState: () => {},
  };
  runtime.liveConnections.set(cwd, live);
  runtime.connectionStates.set(cwd, "idle");
  live.offFrame = handle.transport.onFrame((frame) =>
    deliverFrame(runtime, live, frame),
  );
  live.offClose = handle.onClose((info) =>
    handleConnectionClose(runtime, live, info),
  );
  live.offState = handle.onStateChange((next, detail) =>
    handleConnectionState(runtime, live, next, detail),
  );
  try {
    handle.transport.connect();
  } catch {
    handleExhausted(runtime, live);
  }
}

export function deliverFrame(
  runtime: ChatRuntime,
  live: LiveConnection,
  frame: WireFrame,
): void {
  if (
    frame.type === "init" &&
    (live.cwd === "__default__" || live.cwd === "__home__")
  ) {
    const data = record(frame.data);
    const isHome = data.session_id === "home";
    const realCwd =
      typeof frame.cwd === "string" && frame.cwd ? frame.cwd : live.cwd;
    const target = isHome ? "__home__" : realCwd;
    if (target !== live.cwd) {
      const old = live.cwd;
      if (runtime.state.tabs[target] && target !== old) {
        runtime.closeConnection(old);
        runtime.setState(
          produce((draft) => {
            delete draft.tabs[old];
            if (draft.activeCwd === old) draft.activeCwd = target;
          }),
        );
        runtime.actions.activateTab(target);
        return;
      }
      runtime.setState(
        produce((draft) => {
          const tab = draft.tabs[old];
          if (!tab) return;
          delete draft.tabs[old];
          tab.cwd = target;
          tab.label = isHome
            ? "\u{1F3E0} Home HQ"
            : realCwd.split("/").pop() || realCwd;
          draft.tabs[target] = tab;
          if (draft.activeCwd === old) draft.activeCwd = target;
        }),
      );
      runtime.liveConnections.delete(old);
      live.cwd = target;
      runtime.liveConnections.set(target, live);
      runtime.persistTabs();
    }
  }
  runtime.processFrame(live.cwd, frame);
}

export function handleParked(
  runtime: ChatRuntime,
  live: LiveConnection,
  code: number,
  reason: string,
): void {
  const cwd = live.cwd;
  if (!runtime.state.tabs[cwd] || runtime.state.tabs[cwd]?.terminal !== null)
    return;
  const isActive = runtime.state.activeCwd === cwd;
  runtime.runMutation(cwd, (tab) => {
    handleTerminalClose(tab, {
      ...runtime.reconnectOptions(cwd, isActive),
      code,
      reason,
      addSystemMessage: (text) => addSystemRow(tab, text),
      onParked: () => {
        runtime.deferOrRun(() => {
          runtime.persistTabs();
          runtime.releaseDeadTabUi(cwd);
        });
      },
    });
  });
}

export function handleExhausted(
  runtime: ChatRuntime,
  live: LiveConnection,
): void {
  const cwd = live.cwd;
  if (!runtime.state.tabs[cwd]) return;
  const isActive = runtime.state.activeCwd === cwd;
  runtime.runMutation(cwd, (tab) => {
    handleBudgetExhausted({
      ...runtime.reconnectOptions(cwd, isActive),
      addSystemMessage: (text) => addSystemRow(tab, text),
    });
  });
}

export function handleConnectionState(
  runtime: ChatRuntime,
  live: LiveConnection,
  next: TransportState,
  detail?: TransportCloseInfo,
): void {
  const cwd = live.cwd;
  runtime.connectionStates.set(cwd, next);
  if (!runtime.state.tabs[cwd]) return;
  if (next === "open") {
    runtime.runMutation(cwd, (tab) => {
      tab.connected = true;
      tab.opened = true;
      tab.reconnectAttempts = 0;
    });
    if (runtime.state.activeCwd === cwd)
      runtime.setStatus("Connected", "connected");
    const offer = runtime.state.retryOffer;
    if (offer && (offer.cwd === null || offer.cwd === cwd))
      runtime.control.release();
    return;
  }
  if (next === "connecting" || next === "reconnecting") {
    runtime.runMutation(cwd, (tab) => {
      tab.connected = false;
    });
    if (
      runtime.state.activeCwd === cwd &&
      runtime.state.tabs[cwd]?.terminal === null
    )
      runtime.setStatus(
        next === "connecting" ? "Connecting\u2026" : "Reconnecting\u2026",
        "",
      );
    return;
  }
  if (next === "parked") {
    runtime.runMutation(cwd, (tab) => {
      tab.connected = false;
    });
    runtime.actions.handleParked(
      live,
      detail?.code ?? 1006,
      detail?.reason ?? "",
    );
    return;
  }
  if (next === "exhausted") {
    runtime.runMutation(cwd, (tab) => {
      tab.connected = false;
    });
    runtime.actions.handleExhausted(live);
    return;
  }
  if (next === "closed") {
    runtime.runMutation(cwd, (tab) => {
      tab.connected = false;
    });
  }
}

export function handleConnectionClose(
  runtime: ChatRuntime,
  live: LiveConnection,
  info: TransportCloseInfo,
): void {
  const cwd = live.cwd;
  const tab = runtime.state.tabs[cwd];
  if (!tab || info.terminal || tab.opened || !runtime.options.probeAuth) return;
  void runtime.options
    .probeAuth()
    .then((status) => {
      if (runtime.liveConnections.get(cwd) !== live) return;
      if (status !== 401) return;
      try {
        live.handle.transport.close();
      } catch {
        // Already closed.
      }
      if (runtime.state.activeCwd !== cwd) return;
      const onAuthRetry = () => {
        const ok = (
          runtime.options.reauthenticate ?? (() => promptAndReauthenticate())
        )();
        if (!ok) runtime.control.offer(onAuthRetry, "Auth failed", cwd);
      };
      runtime.control.offer(onAuthRetry, "Auth failed", cwd);
    })
    .catch(() => {});
}

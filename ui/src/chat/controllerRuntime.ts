/**
 * Shared runtime for the chat controller (#1237): Solid store, deferred
 * mutations, Transport-backed send, retry control, and persistence.
 */
import { batch } from "solid-js";
import { createStore, produce, type SetStoreFunction } from "solid-js/store";
import { handleTabFrame, type FrameEffects } from "./frames";
import type { ReconnectOptions, RetryControl } from "./reconnect";
import { savePersistedTabs } from "./tabStore";
import type { TailSender } from "./tabHistory";
import type {
  ChatState,
  ChatTab,
  ConnectionFactory,
  ConnectionHandle,
  OutgoingFrame,
  RetryOffer,
  StorageLike,
  TransportState,
  WireFrame,
} from "./types";

export interface ChatControllerOptions {
  createConnection?: ConnectionFactory;
  storage?: StorageLike | null;
  persist?: boolean;
  restore?: boolean;
  initialCwd?: string;
  probeAuth?: () => Promise<number | null>;
  reauthenticate?: () => boolean;
  schedule?: (fn: () => void, delayMs: number) => unknown;
  onProjectsChanged?: (tab: ChatTab) => void;
  onOpenHealth?: (all: boolean) => void;
  onReload?: () => void;
}

export interface LiveConnection {
  cwd: string;
  handle: ConnectionHandle;
  offFrame: () => void;
  offClose: () => void;
  offState: () => void;
}

export interface ChatRuntime {
  options: ChatControllerOptions;
  state: ChatState;
  setState: SetStoreFunction<ChatState>;
  liveConnections: Map<string, LiveConnection>;
  connectionStates: Map<string, TransportState>;
  actions: {
    connectTab: (cwd: string) => void;
    activateTab: (cwd: string) => void;
    handleParked: (live: LiveConnection, code: number, reason: string) => void;
    handleExhausted: (live: LiveConnection) => void;
  };
  runMutation: (cwd: string, fn: (tab: ChatTab) => void) => void;
  deferOrRun: (op: () => void) => void;
  setStatus: (text: string, tone?: string) => void;
  control: RetryControl;
  sendFrame: (cwd: string, frame: OutgoingFrame) => boolean;
  tailSender: TailSender;
  persistTabs: () => void;
  releaseDeadTabUi: (cwd: string) => void;
  processFrame: (cwd: string, frame: WireFrame) => void;
  closeConnection: (cwd: string) => void;
  reconnectOptions: (cwd: string, isActive: boolean) => ReconnectOptions;
}

export { emptyTab } from "./tabModel";

export function createRuntime(
  options: ChatControllerOptions = {},
): ChatRuntime {
  const [state, setState] = createStore<ChatState>({
    tabs: {},
    activeCwd: "",
    status: { text: "", tone: "" },
    retryOffer: null,
    rpcError: null,
  });
  const liveConnections = new Map<string, LiveConnection>();
  const connectionStates = new Map<string, TransportState>();
  let mutationDepth = 0;
  const deferred: Array<() => void> = [];

  const deferOrRun = (op: () => void) => {
    if (mutationDepth > 0) deferred.push(op);
    else op();
  };
  const runMutation = (cwd: string, fn: (tab: ChatTab) => void) => {
    mutationDepth += 1;
    try {
      setState(
        produce((draft) => {
          const tab = draft.tabs[cwd];
          if (tab) fn(tab);
        }),
      );
    } finally {
      mutationDepth -= 1;
    }
    if (mutationDepth === 0 && deferred.length > 0) {
      const queue = deferred.splice(0);
      // Drain every callback even if one throws, then rethrow the first
      // error: splicing the queue up front must not drop the remainder
      // the way the old shift() loop retained it for the next flush.
      // Note: a nested runMutation during the drain sees mutationDepth
      // back at 0, so it drains its own deferred callbacks before the
      // remaining outer queue here — an ordering change vs. the old
      // shared-queue loop. Currently unreachable in effect: the one
      // deferred callback that runs a nested mutation (onParked ->
      // releaseDeadTabUi) defers nothing during that mutation.
      let firstError: unknown;
      let hasError = false;
      batch(() => {
        for (let i = 0; i < queue.length; i++) {
          try {
            queue[i]?.();
          } catch (err) {
            if (!hasError) {
              hasError = true;
              firstError = err;
            }
          }
        }
      });
      if (hasError) throw firstError;
    }
  };
  const setStatus = (text: string, tone = ""): void => {
    const safeTone =
      tone === "connected" || tone === "warning" || tone === "error"
        ? tone
        : "";
    deferOrRun(() => setState("status", { text, tone: safeTone }));
  };

  let armedDisarm: (() => void) | null = null;
  const control: RetryControl = {
    offer(onRetry, statusText, cwd) {
      control.release();
      const label = statusText || "Disconnected";
      let released = false;
      const disarm = () => {
        if (released) return;
        released = true;
        if (armedDisarm === disarm) armedDisarm = null;
        deferOrRun(() => setState("retryOffer", null));
      };
      armedDisarm = disarm;
      deferOrRun(() =>
        setState("retryOffer", {
          label,
          cwd: cwd ?? null,
          canRetry: true,
          onRetry,
        } satisfies RetryOffer),
      );
      setStatus(label, "error");
      return disarm;
    },
    release() {
      if (armedDisarm) armedDisarm();
    },
  };

  const sendFrame = (cwd: string, frame: OutgoingFrame): boolean => {
    const live = liveConnections.get(cwd);
    if (!live || !live.handle.isOpen()) return false;
    try {
      live.handle.transport.send(JSON.stringify(frame));
      return true;
    } catch {
      return false;
    }
  };
  const tailSender: TailSender = (tab, frame) => sendFrame(tab.cwd, frame);

  const persistTabs = (): void => {
    if (options.persist === false || !options.storage) return;
    const entries = Object.values(state.tabs)
      .filter((tab) => tab.terminal === null)
      .map((tab) => [tab.cwd, { label: tab.label }] as const);
    savePersistedTabs(options.storage, entries, state.activeCwd);
  };
  const releaseDeadTabUi = (cwd: string): void => {
    runMutation(cwd, (tab) => {
      if (tab.queryStartTime > 0) {
        tab.queryStartTime = 0;
        tab.isBusy = false;
      }
    });
  };
  const closeConnection = (cwd: string): void => {
    const live = liveConnections.get(cwd);
    if (!live) return;
    liveConnections.delete(cwd);
    connectionStates.delete(cwd);
    live.offFrame();
    live.offClose();
    live.offState();
    try {
      live.handle.transport.close();
    } catch {
      // A socket already closed needs no further action.
    }
  };
  const applyEffects = (cwd: string, effects: FrameEffects | undefined) => {
    if (!effects) return;
    if (effects.status) setStatus(effects.status.text, effects.status.tone);
    if (effects.rpcError)
      deferOrRun(() => setState("rpcError", effects.rpcError!.message));
    if (effects.projectsChanged) {
      const tab = state.tabs[cwd];
      if (tab) options.onProjectsChanged?.(tab);
      if (tab?.connected)
        sendFrame(cwd, { action: "rpc", method: "projectsList" });
    }
    if (effects.reloadAfterMs !== undefined) {
      const delay = effects.reloadAfterMs;
      const reload = () => {
        if (options.onReload) options.onReload();
        else if (
          typeof location !== "undefined" &&
          typeof location.reload === "function"
        )
          location.reload();
      };
      if (options.schedule) options.schedule(reload, delay);
      else setTimeout(reload, delay);
    }
  };
  const processFrame = (cwd: string, frame: WireFrame): void => {
    if (!state.tabs[cwd]) return;
    const isActive = state.activeCwd === cwd;
    let effects: FrameEffects | undefined;
    runMutation(cwd, (tab) => {
      effects = handleTabFrame(tab, frame, { isActive, sendFrame: tailSender });
    });
    applyEffects(cwd, effects);
  };
  const reconnectOptions = (
    cwd: string,
    isActive: boolean,
  ): ReconnectOptions => ({
    isActive,
    cwd,
    setStatus,
    onRetry: () => runtime.actions.connectTab(cwd),
    addSystemMessage: (text) => text,
    control,
    clearTerminal: () =>
      runMutation(cwd, (tab) => {
        tab.terminal = null;
        tab.terminalReason = null;
      }),
  });

  const runtime: ChatRuntime = {
    options,
    state,
    setState,
    liveConnections,
    connectionStates,
    actions: {
      connectTab: () => {},
      activateTab: () => {},
      handleParked: () => {},
      handleExhausted: () => {},
    },
    runMutation,
    deferOrRun,
    setStatus,
    control,
    sendFrame,
    tailSender,
    persistTabs,
    releaseDeadTabUi,
    processFrame,
    closeConnection,
    reconnectOptions,
  };
  return runtime;
}

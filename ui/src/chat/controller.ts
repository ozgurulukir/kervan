/** Chat shell controller (#1237): composes tab, connection, and message actions. */
import { labelFor } from "../transport/closeCodes";
import { respondPermission, respondTrust } from "./cardActions";
import { panelRpc } from "./panelRpc";
import { createRuntime, type ChatControllerOptions } from "./controllerRuntime";
import {
  connectTab,
  handleExhausted,
  handleParked,
} from "./connectionController";
import {
  abortActive,
  applyClear,
  pressRetry,
  requestTailForActive,
  retryTab,
  submitPrompt,
  type SubmitOptions,
} from "./messageController";
import {
  activateTab,
  boot,
  closeTab,
  createTab,
  openProject,
} from "./tabController";
import type { WireFrame } from "./types";

export type { ChatControllerOptions, SubmitOptions };

export function createChatController(options: ChatControllerOptions = {}) {
  const runtime = createRuntime(options);
  runtime.actions.connectTab = (cwd) => connectTab(runtime, cwd);
  runtime.actions.activateTab = (cwd) => activateTab(runtime, cwd);
  runtime.actions.handleParked = (live, code, reason) =>
    handleParked(runtime, live, code, reason);
  runtime.actions.handleExhausted = (live) => handleExhausted(runtime, live);

  return {
    state: runtime.state,
    createTab: (cwd: string, label?: string) => createTab(runtime, cwd, label),
    openProject: (cwd: string, label?: string) =>
      openProject(runtime, cwd, label),
    activateTab: (cwd: string) => activateTab(runtime, cwd),
    closeTab: (cwd: string) => closeTab(runtime, cwd),
    connectTab: (cwd: string) => connectTab(runtime, cwd),
    disconnectAll: () => {
      for (const cwd of [...runtime.liveConnections.keys()])
        runtime.closeConnection(cwd);
    },
    boot: () => boot(runtime),
    submitPrompt: (text: string, submit: SubmitOptions = {}) =>
      submitPrompt(runtime, text, submit),
    abortActive: () => abortActive(runtime),
    clearActiveTranscript: () => applyClear(runtime, runtime.state.activeCwd),
    pressRetry: () => pressRetry(runtime),
    retryTab: (cwd: string) => retryTab(runtime, cwd),
    handleFrame: (cwd: string, frame: WireFrame) =>
      runtime.processFrame(cwd, frame),
    respondPermission: (
      cwd: string,
      toolUseId: string,
      decision: "allow" | "allow_always" | "deny",
    ) => respondPermission(runtime, cwd, toolUseId, decision),
    respondTrust: (
      cwd: string,
      key: string,
      choice: "full" | "read-only" | "deny",
    ) => respondTrust(runtime, cwd, key, choice),
    setDraft: (text: string) => {
      const cwd = runtime.state.activeCwd;
      if (!cwd) return;
      runtime.runMutation(cwd, (tab) => {
        tab.draft = text;
      });
    },
    setStatus: runtime.setStatus,
    clearRpcError: () => runtime.setState("rpcError", null),
    persistTabs: runtime.persistTabs,
    requestTail: (purpose: string, count: number) =>
      requestTailForActive(runtime, purpose, count),
    requestPanelTail: (count: number) =>
      requestTailForActive(runtime, "panel", count),
    panelRpc: (method: unknown, params?: unknown) =>
      panelRpc(runtime, method, params),
    labelForClose: (code: number, reason = "") => labelFor(code, reason),
  };
}

export type ChatController = ReturnType<typeof createChatController>;

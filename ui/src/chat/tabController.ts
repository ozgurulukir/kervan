/** Tab lifecycle for the chat controller (#1237): create, activate, close, boot. */
import { produce } from "solid-js/store";
import { addSystemRow } from "./frameModel";
import { armParkedRetry } from "./reconnect";
import { askForTail, handleTabTalkTail } from "./tabHistory";
import { loadPersistedTabs } from "./tabStore";
import { inheritDraft, mergeComposer, restoreParkedRefusal } from "./turnState";
import { emptyTab, type ChatRuntime } from "./controllerRuntime";
import { connectTab } from "./connectionController";
import type { ChatTab } from "./types";

export function createTab(
  runtime: ChatRuntime,
  cwd: string,
  label?: string,
): ChatTab {
  if (runtime.state.tabs[cwd]) return runtime.state.tabs[cwd] as ChatTab;
  runtime.setState("tabs", cwd, emptyTab(cwd, label));
  runtime.persistTabs();
  return runtime.state.tabs[cwd] as ChatTab;
}

export function openProject(
  runtime: ChatRuntime,
  cwd: string,
  label?: string,
): void {
  if (runtime.state.tabs[cwd]) {
    activateTab(runtime, cwd);
    return;
  }
  createTab(runtime, cwd, label);
  activateTab(runtime, cwd);
}

export function activateTab(runtime: ChatRuntime, cwd: string): void {
  const existing = runtime.state.tabs[cwd];
  if (!existing) return;
  runtime.control.release();
  runtime.setState("activeCwd", cwd);
  runtime.runMutation(cwd, (tab) => {
    tab.promptHistoryIndex = -1;
    tab.promptHistoryDraft = "";
  });
  const hadPending = Boolean(existing.pendingTail);
  if (existing.pendingTail) {
    const pending = existing.pendingTail;
    runtime.runMutation(cwd, (tab) => {
      tab.pendingTail = null;
      handleTabTalkTail({ data: pending }, tab, "auto");
    });
  }
  if (existing.submitNotice) {
    const notice = existing.submitNotice;
    runtime.runMutation(cwd, (tab) => {
      tab.submitNotice = null;
      addSystemRow(tab, "\u26A0 " + notice);
      const parked = restoreParkedRefusal(tab);
      if (parked) tab.draft = mergeComposer(tab.draft, parked);
    });
  }
  const current = runtime.state.tabs[cwd] as ChatTab;
  if (current.terminal !== null) {
    runtime.runMutation(cwd, (tab) => {
      armParkedRetry(tab, {
        ...runtime.reconnectOptions(cwd, true),
        addSystemMessage: (text) => addSystemRow(tab, text),
      });
    });
  } else {
    const liveState = runtime.connectionStates.get(cwd);
    const isLive =
      liveState === "open" ||
      liveState === "connecting" ||
      liveState === "reconnecting";
    if (!isLive) {
      runtime.runMutation(cwd, (tab) => {
        tab.reconnectAttempts = 0;
      });
      connectTab(runtime, cwd);
    }
    const after = runtime.state.tabs[cwd] as ChatTab;
    const nowState = runtime.connectionStates.get(cwd);
    if (after.connected) runtime.setStatus("Connected", "connected");
    else if (nowState !== "exhausted")
      runtime.setStatus("Connecting\u2026", "");
  }
  const afterTail = runtime.state.tabs[cwd] as ChatTab;
  if (
    !hadPending &&
    afterTail.terminal === null &&
    afterTail.connected &&
    afterTail.tailFetchedFor !== afterTail.msgCount
  ) {
    runtime.runMutation(cwd, (tab) => {
      askForTail(tab, "auto", runtime.tailSender);
    });
  }
  runtime.persistTabs();
}

export function closeTab(runtime: ChatRuntime, cwd: string): void {
  const keys = Object.keys(runtime.state.tabs);
  if (keys.length <= 1) return;
  const tab = runtime.state.tabs[cwd];
  if (!tab) return;
  const draftText = tab.draft;
  const wasActive = runtime.state.activeCwd === cwd;
  if (runtime.state.retryOffer?.cwd === cwd) runtime.control.release();
  runtime.closeConnection(cwd);
  runtime.setState(
    produce((draft) => {
      delete draft.tabs[cwd];
    }),
  );
  if (wasActive) {
    const next = Object.keys(runtime.state.tabs).at(-1);
    if (next) {
      runtime.runMutation(next, (target) => inheritDraft(target, draftText));
      activateTab(runtime, next);
    }
  }
  runtime.persistTabs();
}

export function boot(runtime: ChatRuntime): void {
  const storage = runtime.options.storage ?? null;
  const saved =
    runtime.options.restore !== false && storage
      ? loadPersistedTabs(storage, 5)
      : null;
  if (saved && saved.tabs.length) {
    for (const entry of saved.tabs) {
      createTab(runtime, entry.cwd, entry.label);
      connectTab(runtime, entry.cwd);
    }
    activateTab(runtime, saved.active);
    return;
  }
  const initial = runtime.options.initialCwd ?? "__default__";
  createTab(runtime, initial, "Connecting...");
  activateTab(runtime, initial);
}

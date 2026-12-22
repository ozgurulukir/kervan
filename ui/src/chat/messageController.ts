/** Prompt, abort, retry, and local slash-command actions (#1237). */
import type { StagedAttachment } from "./attachments";
import { addSystemRow, appendUserRow } from "./frameModel";
import { requestTail } from "./tabHistory";
import type { ChatRuntime } from "./controllerRuntime";
import { connectTab } from "./connectionController";
import {
  clearTranscript,
  retirePendingTools,
  resetTurnState,
  type ClearDecision,
} from "./turnState";
import type { OutgoingFrame } from "./types";

export interface SubmitOptions {
  attachments?: StagedAttachment[];
  images?: string[];
  docs?: string[];
}

export function applyClear(runtime: ChatRuntime, cwd: string): void {
  let decision: ClearDecision | undefined;
  runtime.runMutation(cwd, (tab) => {
    decision = clearTranscript(tab);
    if (decision && !decision.ok && decision.notice)
      addSystemRow(tab, decision.notice);
  });
  if (decision && !decision.ok && decision.status)
    runtime.setStatus(decision.status, "error");
}

export function abortActive(runtime: ChatRuntime): void {
  const cwd = runtime.state.activeCwd;
  if (!cwd || !runtime.state.tabs[cwd]) return;
  if (runtime.liveConnections.get(cwd)?.handle.isOpen())
    runtime.sendFrame(cwd, { action: "abort" });
  runtime.runMutation(cwd, (tab) => {
    retirePendingTools(tab, "Aborted");
    addSystemRow(tab, "Aborted", "warning");
    resetTurnState(tab);
    tab.isBusy = false;
  });
}

export function requestTailForActive(
  runtime: ChatRuntime,
  purpose: string,
  count: number,
): boolean {
  const cwd = runtime.state.activeCwd;
  if (!cwd || !runtime.state.tabs[cwd]) return false;
  let sent = false;
  runtime.runMutation(cwd, (tab) => {
    sent = requestTail(tab, purpose, count, runtime.tailSender);
  });
  return sent;
}

export function submitPrompt(
  runtime: ChatRuntime,
  rawText: string,
  submit: SubmitOptions = {},
): boolean {
  const text = rawText ?? "";
  const cwd = runtime.state.activeCwd;
  const tab = runtime.state.tabs[cwd];
  if (!tab) return false;
  const hasAttachments =
    Boolean(submit.attachments?.length) ||
    Boolean(submit.images?.length) ||
    Boolean(submit.docs?.length);
  if (!text.trim() && !hasAttachments) return false;
  const connection = runtime.liveConnections.get(cwd);
  const open = connection?.handle.isOpen() === true;
  if (!open) {
    if (!text.startsWith("/")) {
      runtime.runMutation(cwd, (target) => {
        if (target.terminal !== null)
          addSystemRow(
            target,
            "This tab is not connected \u2014 press Retry in the sidebar to reconnect.",
            "error",
          );
        else if (connection)
          addSystemRow(
            target,
            "Still connecting \u2014 try again in a moment.",
            "clock",
          );
      });
      if (tab.terminal !== null)
        runtime.setStatus("Not connected \u2014 press Retry", "error");
      else if (connection) runtime.setStatus("Connecting\u2026", "");
    }
    return false;
  }
  if (text.startsWith("/") && !hasAttachments) {
    if (text === "/compact") {
      runtime.sendFrame(cwd, { action: "compact" });
      runtime.runMutation(cwd, (target) =>
        addSystemRow(target, "Compacting...", "compact"),
      );
      return true;
    }
    if (text === "/history") {
      requestTailForActive(runtime, "explicit", 100);
      return true;
    }
    if (text === "/clear") {
      applyClear(runtime, cwd);
      return true;
    }
    if (text === "/abort") {
      abortActive(runtime);
      return true;
    }
    if (text === "/health" || text === "/health all") {
      runtime.options.onOpenHealth?.(text === "/health all");
      runtime.sendFrame(cwd, { action: "rpc", method: "toolHealth" });
      return true;
    }
  }
  if (tab.queryStartTime > 0) {
    runtime.runMutation(cwd, (target) =>
      addSystemRow(
        target,
        "A turn is running \u2014 abort it before sending",
        "warning",
      ),
    );
    runtime.setStatus(
      "A turn is running \u2014 abort it before sending",
      "error",
    );
    return false;
  }
  runtime.runMutation(cwd, (target) => {
    const userRowId = appendUserRow(target, text, {
      images: submit.images,
      docs: submit.docs,
    });
    target.pendingUserRowId = userRowId;
    const entry = text.trim();
    if (entry && entry !== target.promptHistory.at(-1)) {
      target.promptHistory.push(entry);
      if (target.promptHistory.length > 100) target.promptHistory.shift();
      target.promptHistoryIndex = -1;
      target.promptHistoryDraft = "";
    }
    target.currentText = "";
    target.thinkingText = "";
    target.submitText = text;
    target.attachmentsRefused = Boolean(submit.attachments?.length);
    target.isStreaming = false;
    target.toolCount = 0;
    target.loopNum = 0;
    target.loopToolCount = 0;
    target.lastStreamType = "";
    target.currentAssistantId = null;
    target.submitNotice = null;
    retirePendingTools(target, "Superseded by a new turn");
    target.queryStartTime = Date.now();
    target.isBusy = true;
  });
  const frame: OutgoingFrame = { action: "submit", prompt: text };
  if (submit.attachments?.length) frame.attachments = submit.attachments;
  return runtime.sendFrame(cwd, frame);
}

export function retryTab(runtime: ChatRuntime, cwd: string): void {
  const offer = runtime.state.retryOffer;
  if (offer && (offer.cwd === cwd || offer.cwd === null)) {
    runtime.control.release();
    offer.onRetry();
    return;
  }
  runtime.runMutation(cwd, (tab) => {
    tab.terminal = null;
    tab.terminalReason = null;
    tab.reconnectAttempts = 0;
  });
  connectTab(runtime, cwd);
}

export function pressRetry(runtime: ChatRuntime): void {
  const offer = runtime.state.retryOffer;
  if (!offer) return;
  runtime.control.release();
  offer.onRetry();
}

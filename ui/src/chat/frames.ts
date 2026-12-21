/** Frame dispatch for one owning tab (#736, #739, #764, #1200). */
import { rpcResultError } from "./rpcErrorGuard";
import { addSystemRow, addTrustBlock, trustCardKey } from "./frameModel";
import { tokenCountLabel } from "./format";
import { applyStreamEvent } from "./streamEvents";
import {
  askForTail,
  forgetTailRequest,
  handleTabTalkTail,
  type TailSender,
} from "./tabHistory";
import {
  mergeComposer,
  releaseUnstartedTurn,
  resetTurnState,
} from "./turnState";
import type {
  ChatStatus,
  ChatTab,
  OutgoingFrame,
  TalkTailData,
  WireFrame,
} from "./types";

export interface FrameContext {
  isActive: boolean;
  sendFrame: TailSender;
}

export interface FrameEffects {
  status?: ChatStatus;
  rpcError?: { message: string; method: string; isActiveTab: boolean };
  reloadAfterMs?: number;
  projectsChanged?: boolean;
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object"
    ? (value as Record<string, unknown>)
    : {};
}

export function reconcileTurnAction(
  serverActive: unknown,
  clientBusy: boolean,
  outcome: unknown,
): { busy: boolean; reset: boolean } {
  if (typeof serverActive !== "boolean")
    return { busy: clientBusy, reset: false };
  if (outcome === "result" || outcome === "error")
    return { busy: false, reset: true };
  if (serverActive) return { busy: true, reset: false };
  return { busy: false, reset: clientBusy };
}

function applyRelease(
  tab: ChatTab,
  isActive: boolean,
  message: string | undefined,
  turnStillRunning: boolean,
  effects: FrameEffects,
): void {
  const decision = releaseUnstartedTurn(
    tab,
    isActive,
    message,
    turnStillRunning,
  );
  tab.isBusy = decision.busy;
  if (!decision.noticeWhileActive) return;
  if (decision.restoreText)
    tab.draft = mergeComposer(tab.draft, decision.restoreText);
  addSystemRow(tab, decision.notice);
  effects.status = { text: decision.status, tone: "error" };
}

function handleInit(
  tab: ChatTab,
  frame: WireFrame,
  ctx: FrameContext,
  effects: FrameEffects,
): void {
  const data = record(frame.data);
  tab.tailQueue.length = 0;
  tab.sessionId = String(data.session_id ?? "");
  const count = Number(data.message_count ?? 0);
  tab.msgCount = Number.isFinite(count) ? count : 0;
  if (typeof data.model === "string") tab.model = data.model;
  if (typeof data.active_model === "string") tab.model = data.active_model;
  const wasRunning = tab.queryStartTime;
  const reconcile = reconcileTurnAction(
    data.turn_active,
    tab.queryStartTime > 0,
    data.turn_outcome,
  );
  if (reconcile.reset) {
    resetTurnState(tab, "Turn ended while reconnecting");
    if (ctx.isActive && data.turn_outcome) {
      const outcome =
        data.turn_outcome === "error" ? "ended with an error" : "finished";
      addSystemRow(
        tab,
        "\u2139\uFE0F Previous turn " + outcome + " while reconnecting.",
      );
    }
  }
  tab.queryStartTime = reconcile.busy
    ? wasRunning > 0
      ? wasRunning
      : Date.now()
    : 0;
  tab.isBusy = reconcile.busy;
  if (ctx.isActive) effects.status = { text: "Connected", tone: "connected" };
  if (tab.connected) {
    ctx.sendFrame(tab, { action: "rpc", method: "session.tokens" });
    askForTail(tab, "auto", ctx.sendFrame);
  }
}

function handleRpcResult(
  tab: ChatTab,
  frame: WireFrame,
  ctx: FrameContext,
  effects: FrameEffects,
): void {
  const error = rpcResultError(frame);
  if (error) {
    forgetTailRequest(tab, { method: frame.method });
    effects.rpcError = {
      message: error,
      method: String(frame.method ?? ""),
      isActiveTab: ctx.isActive,
    };
    return;
  }
  const data = record(frame.data);
  if (frame.method === "session.tokens") {
    const count = Number(data.current_tokens ?? 0);
    tab.contextTokens = Number.isFinite(count) ? count : 0;
  } else if (frame.method === "talkTail") {
    const purpose = tab.tailQueue.shift() ?? "explicit";
    if (purpose === "panel") return;
    if (ctx.isActive) {
      const action = handleTabTalkTail(
        { data: record(frame.data) as TalkTailData },
        tab,
        purpose,
      );
      if (action === "replay" || action === "inline")
        tab.tailFetchedFor = tab.msgCount;
    } else if (purpose === "auto") {
      tab.pendingTail = record(frame.data) as TalkTailData;
      tab.tailFetchedFor = tab.msgCount;
    }
  }
}

function handleSubmitDone(
  tab: ChatTab,
  frame: WireFrame,
  ctx: FrameContext,
  effects: FrameEffects,
): void {
  const data = record(frame.data);
  if (
    data.success !== false &&
    /^\/(projects?\s+(new|desc|prune|remove|rm)\b|trust\s+(?:add|revoke)\b)/.test(
      tab.submitText || "",
    )
  )
    effects.projectsChanged = true;
  if (tab.queryStartTime > 0) {
    const notice =
      data.status === "error"
        ? "The turn ended without a result"
        : "The turn finished without a result frame";
    resetTurnState(tab, notice);
    tab.isBusy = false;
    if (ctx.isActive) {
      addSystemRow(tab, "\u26A0 " + notice);
      effects.status = { text: notice, tone: "error" };
    } else {
      tab.submitNotice = notice;
    }
  }
}

export function handleTabFrame(
  tab: ChatTab,
  frame: WireFrame,
  ctx: FrameContext,
): FrameEffects {
  const effects: FrameEffects = {};
  const data = record(frame.data);
  switch (frame.type) {
    case "init":
      handleInit(tab, frame, ctx, effects);
      break;
    case "stream":
      if (frame.data && typeof frame.data === "object" && "type" in data) {
        applyStreamEvent(tab, data);
        if (data.type === "result" && tab.connected)
          ctx.sendFrame(tab, { action: "rpc", method: "session.tokens" });
      }
      break;
    case "rpcResult":
      handleRpcResult(tab, frame, ctx, effects);
      break;
    case "compactDone":
      if (ctx.isActive) {
        addSystemRow(
          tab,
          "\u{1F5DC}\uFE0F Compacted: " +
            tokenCountLabel(data.tokens_before) +
            " \u2192 " +
            tokenCountLabel(data.tokens_after) +
            " tokens",
        );
      }
      break;
    case "trustCard":
      addTrustBlock(tab, {
        key: trustCardKey(data),
        canonicalPath: String(data.canonical_path ?? data.cwd ?? ""),
        cwd: typeof data.cwd === "string" ? data.cwd : undefined,
        sha256: String(data.path_sha256 ?? ""),
      });
      break;
    case "trustGranted":
      addSystemRow(
        tab,
        "\u{1F6E1}\uFE0F Workspace trusted (" +
          String(data.scope ?? "") +
          "). Reloading\u2026",
      );
      effects.reloadAfterMs = 900;
      break;
    case "trustDenied":
      addSystemRow(
        tab,
        "\u26D4\uFE0F Workspace trust denied \u2014 this tab stays closed to the agent. Grant from the host later with `kervan trust add <path>`.",
      );
      break;
    case "trustError": {
      const remediation = String(data.remediation ?? "");
      addSystemRow(
        tab,
        "\u26A0\uFE0F " +
          String(data.message || "Workspace trust grant failed") +
          (remediation ? " \u2014 " + remediation : ""),
      );
      break;
    }
    case "error": {
      const message =
        typeof frame.message === "string" ? frame.message : undefined;
      if (
        (frame.action === "submit" || frame.code === -32001) &&
        tab.queryStartTime > 0 &&
        !tab.isStreaming
      ) {
        applyRelease(
          tab,
          ctx.isActive,
          message,
          frame.code === -32001,
          effects,
        );
      } else if (ctx.isActive) {
        effects.status = { text: message ?? "", tone: "error" };
      }
      break;
    }
    case "submitRejected":
      applyRelease(
        tab,
        ctx.isActive,
        typeof frame.message === "string" ? frame.message : undefined,
        frame.busy === true,
        effects,
      );
      break;
    case "submitDone":
      handleSubmitDone(tab, frame, ctx, effects);
      break;
    default:
      break;
  }
  return effects;
}

export type { OutgoingFrame };

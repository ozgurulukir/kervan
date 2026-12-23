/**
 * Shared chat model for the migrated SolidJS shell (#1237).
 *
 * Every piece of transcript state lives on the owning `ChatTab`, so a background
 * tab keeps streaming text, tool cards, and parked history replies without the
 * active tab's renderer (the #736 / #764 / #739 replay invariants). View
 * components only read these fields and render values as text nodes.
 */
import type {
  Transport,
  TransportCloseInfo,
  TransportState,
  WireFrame,
} from "../transport/types";

export type ChatRole = "user" | "assistant" | "system";

export interface ToolRef {
  name: string;
  detail?: string;
}

export interface HistoryMessage {
  role?: string;
  text?: string;
  tools?: (ToolRef | string)[];
  timestamp?: string;
}

export interface TalkTailData {
  messages?: HistoryMessage[];
  count?: unknown;
  total?: unknown;
}

export interface ToolCardState {
  toolUseId: string;
  name: string;
  input: Record<string, unknown>;
  status: "running" | "ok" | "error" | "retired";
  output?: unknown;
  isError?: boolean;
  retiredLabel?: string;
  detail?: string;
}

export interface PermissionCardState {
  toolUseId: string;
  toolName: string;
  input: Record<string, unknown>;
  targetPath?: string;
  decision?: "allow" | "allow_always" | "deny";
}

export interface TrustCardState {
  key: string;
  canonicalPath: string;
  cwd?: string;
  sha256: string;
  decided?: "full" | "read-only" | "deny";
}

export interface StatsInfo {
  toolCount: number;
  inputTokens?: number;
  outputTokens?: number;
  costUsd?: number;
  seconds?: number;
}

export type AssistantBlock =
  | { kind: "text"; id: string; text: string; streaming?: boolean }
  | { kind: "thinking"; id: string; text: string; active?: boolean }
  | { kind: "tool"; id: string; card: ToolCardState }
  | { kind: "permission"; id: string; card: PermissionCardState }
  | { kind: "trust"; id: string; card: TrustCardState }
  | { kind: "loop"; id: string; loop: number; toolCount?: number }
  | { kind: "stats"; id: string; stats: StatsInfo }
  | { kind: "error"; id: string; code: string; message: string }
  | { kind: "model_fallback"; id: string; from: string; to: string }
  | { kind: "notice"; id: string; text: string };

export type SystemRowIcon =
  "compact" | "warning" | "error" | "shield" | "clock" | "info";

export type ChatRow =
  | {
      kind: "user";
      id: string;
      text: string;
      images?: string[];
      docs?: string[];
      unsentReason?: string;
    }
  | { kind: "assistant"; id: string; blocks: AssistantBlock[] }
  | {
      kind: "system";
      id: string;
      text: string;
      official?: boolean;
      icon?: SystemRowIcon;
    }
  | {
      kind: "history";
      id: string;
      count: unknown;
      total: unknown;
      messages: HistoryMessage[];
    };

export interface ChatTab {
  cwd: string;
  label: string;
  sessionId: string;
  msgCount: number;
  contextTokens: number;
  totalCost: number;
  isBusy: boolean;
  isStreaming: boolean;
  queryStartTime: number;
  currentText: string;
  thinkingText: string;
  toolCount: number;
  loopNum: number;
  loopToolCount: number;
  lastStreamType: string;
  rows: ChatRow[];
  pendingPromptCount: number;
  pendingTools: Record<string, ToolCardState>;
  pendingTail: TalkTailData | null;
  tailFetchedFor: number;
  tailQueue: string[];
  draft: string;
  submitText: string;
  submitNotice: string | null;
  refusedText: string;
  attachmentsRefused: boolean;
  currentAssistantId: string | null;
  pendingUserRowId: string | null;
  terminal: number | null;
  terminalReason: string | null;
  reconnectAttempts: number;
  connected: boolean;
  opened: boolean;
  trimmed: boolean;
  promptHistory: string[];
  promptHistoryIndex: number;
  promptHistoryDraft: string;
  model: string;
}

export interface RetryOffer {
  label: string;
  cwd: string | null;
  canRetry: boolean;
  onRetry: () => void;
}

export interface ChatStatus {
  text: string;
  tone: "" | "connected" | "warning" | "error";
}

export interface ChatState {
  tabs: Record<string, ChatTab>;
  activeCwd: string;
  status: ChatStatus;
  retryOffer: RetryOffer | null;
  rpcError: string | null;
}

/** One connection per tab: Transport is the only socket seam chat code sees. */
export interface ConnectionHandle {
  transport: Transport;
  isOpen(): boolean;
  retry(): void;
  onClose(listener: (info: TransportCloseInfo) => void): () => void;
  onStateChange(
    listener: (state: TransportState, detail?: TransportCloseInfo) => void,
  ): () => void;
}

export type ConnectionFactory = (cwd: string) => ConnectionHandle;

export interface PersistedTab {
  cwd: string;
  label: string;
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export type FrameSender = Transport["send"];
export type OutgoingFrame = Record<string, unknown>;

export type { Transport, TransportCloseInfo, TransportState, WireFrame };

import type * as readline from "readline";
import type { IpcClient } from "../client.js";
import type { ControlChannel } from "../controlChannel.js";

export interface CliContext {
  client: IpcClient;
  control: ControlChannel;
  socketPath: string;
  rl: readline.Interface;
  currentModel?: string;
  availableModels?: string[];
  verboseMode?: boolean;
  thinkingEnabled?: boolean;
  /// Budget (tokens) used when toggling thinking on; sourced from the
  /// `--think [n]` launch flag. Commands fall back to their own default.
  thinkingBudget?: number;
  debugMode?: boolean;
  /// Re-arms first-query debug instrumentation after `/debug` turns timing
  /// back on. Optional: contexts without debug-timing state simply omit it.
  resetDebugState?: () => void;
  /// Synchronous turn-lifecycle reset for the abort path: clears the
  /// stream view's turnStack/pendingTools so a late tool_result cannot
  /// render under the aborted turn (#1508). Optional: contexts without
  /// a stream view simply omit it, mirroring `resetDebugState`.
  resetTurnState?: () => void;
  sessionId?: string;
  isStreaming: boolean;
  currentText: string;
  toolCount: number;
  queryStartTime: number;
  /// Stage an attachment (e.g. from /doc) onto the next message. The
  /// attachment list itself is REPL-loop state (consumed+reassigned by the
  /// submit paths), so commands receive this seam instead of the list.
  stageAttachment: (attachment: Record<string, unknown>) => void;
  startSpinner: (text: string) => void;
  stopSpinner: () => void;
  updatePrompt?: () => void;
  printPrompt: () => void;
  renderMarkdown?: (text: string) => string;
}

export type CommandHandler = (
  args: string,
  ctx: CliContext,
) => Promise<void> | void;

export interface CommandEntry {
  names: string[];
  section?: string;
  help?: string;
  label?: string;
  handler?: CommandHandler;
}

export interface CliCommand {
  name: string;
  aliases?: string[];
  section: string;
  description: string;
  usage?: string;
  execute: CommandHandler;
}

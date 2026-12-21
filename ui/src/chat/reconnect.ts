/** Reconnect policy migrated from `reconnect.js` (#779, #783, #789) onto Transport. */
import { classifyClose, hintFor, labelFor } from "../transport/closeCodes";
import {
  MAX_RECONNECT_ATTEMPTS,
  planReconnect,
  type ReconnectPlan,
} from "../transport/reconnect";

export { MAX_RECONNECT_ATTEMPTS, planReconnect };
export type { ReconnectPlan };

export interface ReconnectTab {
  terminal: number | null;
  terminalReason: string | null;
  reconnectAttempts: number;
  connected?: boolean;
  opened?: boolean;
  parkRow?: unknown;
}

export interface RetryControl {
  offer(
    onRetry: () => void,
    statusText?: string,
    cwd?: string,
    rowEl?: unknown,
  ): (() => void) | null;
  release(): void;
}

export interface ReconnectOptions {
  isActive: boolean;
  cwd: string;
  setStatus?: (text: string, tone?: string) => void;
  onRetry?: () => void;
  addSystemMessage?: (text: string) => unknown;
  onParked?: () => void;
  stillCurrent?: () => boolean;
  probeAuth?: () => Promise<number | null>;
  reauthenticate?: () => boolean;
  control?: RetryControl;
  rowEl?: unknown;
  /** Clear a parked tab through its owner (reactive stores cannot use drafts). */
  clearTerminal?: () => void;
}

/** Budget spent: offer the one control, or name the two remaining ways out. */
export function handleBudgetExhausted(opts: ReconnectOptions): null {
  const armed = opts.isActive
    ? opts.control?.offer(opts.onRetry ?? (() => {}), undefined, opts.cwd)
    : null;
  if (!armed) {
    const said = opts.isActive
      ? "Disconnected \u2014 retry budget spent and no Retry control on this page; switch tabs or reload to reconnect"
      : "Disconnected \u2014 retry budget spent; switch back to this tab to reconnect";
    opts.addSystemMessage?.(
      "\u26D4 " + (opts.cwd ? "(" + opts.cwd + ") " : "") + said + ".",
    );
    if (opts.isActive) opts.setStatus?.(said, "error");
  }
  return null;
}

export function handleDrop(
  tab: ReconnectTab,
  opts: ReconnectOptions,
): ReconnectPlan | null {
  tab.reconnectAttempts = (tab.reconnectAttempts || 0) + 1;
  const plan = planReconnect(tab.reconnectAttempts);
  if (!plan) return handleBudgetExhausted(opts);
  if (opts.isActive) {
    opts.setStatus?.(
      "Reconnecting in " + (plan.delayMs / 1000).toFixed(0) + "s\u2026",
      "warning",
    );
  }
  return plan;
}

export function armParkedRetry(
  tab: ReconnectTab,
  opts: ReconnectOptions,
): boolean {
  opts.control?.release();
  if (!tab.terminal) return false;
  if (!opts.control) return false;
  return (
    opts.control.offer(
      () => {
        if (opts.clearTerminal) {
          opts.clearTerminal();
        } else {
          tab.terminal = null;
          tab.terminalReason = null;
          tab.parkRow = null;
        }
        opts.onRetry?.();
      },
      labelFor(tab.terminal, tab.terminalReason ?? ""),
      opts.cwd,
      opts.rowEl ?? tab.parkRow,
    ) !== null
  );
}

export function handleTerminalClose(
  tab: ReconnectTab,
  opts: ReconnectOptions & { code: number; reason: string },
): null {
  const label = labelFor(opts.code, opts.reason);
  tab.terminal = opts.code;
  tab.terminalReason = opts.reason ?? null;
  tab.reconnectAttempts = 0;
  opts.onParked?.();
  const row = opts.addSystemMessage?.(
    "\u26D4 " +
      label +
      (opts.cwd ? " (" + opts.cwd + ")" : "") +
      " \u2014 this tab will not reconnect on its own. " +
      hintFor(opts.code, opts.reason) +
      (opts.control
        ? ""
        : " reconnectControl.js did not load \u2014 reload the page to get the Retry control back."),
  );
  tab.parkRow = row ?? null;
  if (!opts.isActive) return null;
  if (!armParkedRetry(tab, { ...opts, rowEl: row }))
    opts.setStatus?.(label + " \u2014 not reconnecting", "error");
  return null;
}

export async function handleClose(
  tab: ReconnectTab,
  evt: { code?: unknown; reason?: unknown },
  opts: ReconnectOptions,
): Promise<ReconnectPlan | null> {
  const code = evt && typeof evt.code === "number" ? evt.code : 1006;
  const reason = evt && typeof evt.reason === "string" ? evt.reason : "";
  if (classifyClose(code, reason) === "terminal") {
    return handleTerminalClose(tab, { ...opts, code, reason });
  }
  if (!tab.opened && opts.probeAuth) {
    const status = await opts.probeAuth().catch(() => null);
    if (opts.stillCurrent && !opts.stillCurrent()) return null;
    if (status === 401) {
      if (opts.isActive && opts.control) {
        const armAuthRetry = () =>
          opts.control?.offer(onAuthRetry, "Auth failed", opts.cwd);
        const onAuthRetry = () => {
          if (!opts.reauthenticate?.()) armAuthRetry();
        };
        armAuthRetry();
      }
      return null;
    }
  }
  return handleDrop(tab, opts);
}

export function reviveIfDead(
  tab: ReconnectTab,
  cwd: string,
  connectTab: (cwd: string) => void,
  opts: { isLive?: () => boolean; hasTimer?: boolean } = {},
): boolean {
  const live = opts.isLive ?? (() => tab.connected === true);
  if (live() || opts.hasTimer || tab.terminal) return false;
  tab.reconnectAttempts = 0;
  connectTab(cwd);
  return true;
}

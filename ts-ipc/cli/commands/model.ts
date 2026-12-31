/**
 * Intentionally exceeds the 300-line guideline: the model info/switch surface
 * keeps its private modelExtended delegate (budget/route/list) in-module per
 * the extraction contract — splitting would expose the delegate as interface.
 */
import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GRAY,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import { loadConfig } from "../../config.js";
import { maskSecret } from "../../mask.js";
import type { SessionCostResult } from "../../protocol/payloads.js";
import type { CliCommand, CliContext } from "../types.js";

export const thinkCommand: CliCommand = {
  name: "/think",
  section: "Conversation",
  description: "Toggle extended thinking mode",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    ctx.thinkingEnabled = !ctx.thinkingEnabled;
    // Honor the launch-flag budget (--think [n]) via ctx; tests and other
    // contexts without the seam keep the historic 10000 default.
    const thinkingBudget = ctx.thinkingBudget ?? 10000;
    const settings = ctx.thinkingEnabled
      ? { thinking: { mode: "enabled", budget_tokens: thinkingBudget } }
      : { thinking: { mode: "disabled" } };
    try {
      await ctx.client.call("updateSettings", { settings });
      if (ctx.thinkingEnabled) {
        console.log(
          `\n${FG_GREEN}${BOLD}Extended thinking enabled${RESET} ${DIM}(budget: ${thinkingBudget} tokens)${RESET}\n`,
        );
      } else {
        console.log(`\n${FG_YELLOW}Extended thinking disabled${RESET}\n`);
      }
    } catch (err) {
      console.error(
        `${FG_RED}Failed to update thinking settings: ${err}${RESET}`,
      );
    }
    ctx.rl.prompt();
  },
};

export const abortCommand: CliCommand = {
  name: "/abort",
  section: "Conversation",
  description: "Cancel current request",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    ctx.stopSpinner();
    // Clear the turn lifecycle (turnStack/pendingTools) synchronously,
    // before the abort round-trip: a tool_result arriving while the
    // control call is in flight must not render under the aborted
    // turn (#1508). The seam is idempotent with the field resets below
    // (both write the same zeros through the CLI proxy accessors).
    ctx.resetTurnState?.();
    ctx.currentText = "";
    ctx.isStreaming = false;
    ctx.toolCount = 0;
    ctx.queryStartTime = 0;
    try {
      await ctx.control.call("abort");
    } catch {}
    console.log(`${FG_YELLOW}⚠ Aborted.${RESET}`);
    ctx.rl.prompt();
  },
};

export const debugCommand: CliCommand = {
  name: "/debug",
  section: "Conversation",
  description: "Toggle timing debug for next query",
  execute: (_args: string, ctx: CliContext): void => {
    ctx.debugMode = !ctx.debugMode;
    if (ctx.debugMode) {
      // Re-arm first-query instrumentation, mirroring the inline REPL
      // handler: without this the timing report prints exactly once per
      // session and later /debug cycles stay silent.
      ctx.resetDebugState?.();
    }
    console.log(
      `\n${ctx.debugMode ? FG_GREEN : FG_YELLOW}Debug timing for next query: ${ctx.debugMode ? "on" : "off"}${RESET}\n`,
    );
    ctx.rl.prompt();
  },
};

export const tokensCommand: CliCommand = {
  name: "/tokens",
  aliases: ["/token"],
  section: "Session & Info",
  description: "Show token usage stats",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    try {
      const result = await ctx.client.call("session.tokens");
      if (result && result.current_tokens !== undefined) {
        const ctxWin = result.context_window ?? 0;
        const pct =
          ctxWin > 0
            ? ((result.current_tokens / ctxWin) * 100).toFixed(1)
            : "?";
        const remaining = Math.max(0, ctxWin - result.current_tokens);
        const thrRatio = result.threshold_ratio ?? 0;
        const untilCompact =
          thrRatio > 0
            ? Math.max(0, Math.round(ctxWin * thrRatio) - result.current_tokens)
            : remaining;
        console.log(
          `\n${FG_ORANGE}${BOLD}📊 Token Usage${RESET} ${DIM}(session: ${String(result.session_id ?? "").slice(0, 8) || "?"})${RESET}`,
        );
        console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
        console.log(
          `  ${FG_WHITE}In use:${RESET}     ${FG_CYAN}${(result.current_tokens ?? 0).toLocaleString()}${RESET} / ${ctxWin.toLocaleString()} tokens ${DIM}(${pct}%)${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}Until compact:${RESET}     ${FG_YELLOW}${untilCompact.toLocaleString()}${RESET} tokens ${DIM}(${(thrRatio * 100).toFixed(0)}% threshold)${RESET}`,
        );
        console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
        console.log(
          `  ${FG_WHITE}Total input:${RESET}     ${result.total_input_tokens != null ? (result.total_input_tokens as number).toLocaleString() : "N/A"}`,
        );
        console.log(
          `  ${FG_WHITE}Total output:${RESET}     ${result.total_output_tokens != null ? (result.total_output_tokens as number).toLocaleString() : "N/A"}`,
        );
        console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
        console.log(
          `  ${DIM}model: ${result.model ?? "unknown"} | window: ${ctxWin > 0 ? (ctxWin / 1_000_000).toFixed(1) + "M" : "?"}${RESET}\n`,
        );
      } else {
        console.log(`\n${FG_YELLOW}⚠ Token data unavailable${RESET}\n`);
      }
    } catch (err) {
      console.error(`${FG_RED}Failed to get token usage: ${err}${RESET}\n`);
    }
    ctx.rl.prompt();
  },
};

export const rateCommand: CliCommand = {
  name: "/rate",
  section: "Session & Info",
  description: "Rate the last interaction: /rate <good|bad|neutral>",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const rating = args.trim().toLowerCase();
    if (!["good", "bad", "neutral"].includes(rating)) {
      console.log(
        `\n${FG_YELLOW}Usage: /rate <good|bad|neutral> — rate the last interaction for preference data${RESET}\n`,
      );
      ctx.rl.prompt();
      return;
    }
    try {
      const result = await ctx.client.call("evolution.rateTrajectory", {
        rating,
        session_id: ctx.sessionId,
      });
      const rated = result;
      const where = rated.timestamp
        ? `Rated: ${rated.timestamp} (trajectory ${String(rated.trajectory_id ?? "").slice(0, 8)})`
        : `Rated last interaction: ${rating}`;
      let candidateNote = "";
      if (rated.pending_candidates != null) {
        candidateNote = rated.candidate_name
          ? ` Candidate '${rated.candidate_name}' extracted (${rated.pending_candidates} pending, cap 200).`
          : ` No candidate extracted (${rated.pending_candidates} pending).`;
      }
      console.log(`\n${FG_GREEN}✓ ${where}${candidateNote}${RESET}\n`);
    } catch (err: any) {
      console.error(
        `${FG_RED}Failed to record rating: ${err?.message || err}${RESET}\n`,
      );
    }
    ctx.rl.prompt();
  },
};

export const costCommand: CliCommand = {
  name: "/cost",
  section: "Session & Info",
  description: "Show cost estimate",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    try {
      // Wire field names come from scm_session_cost (shared_client/history.rs):
      // session_cost_usd / total_input_tokens / total_output_tokens /
      // input_price_per_mtok / output_price_per_mtok — the old phantom
      // session_cost / *_tokens / *_per_million reads rendered N/A forever.
      const result = await ctx.client.request<SessionCostResult>(
        "session.cost",
        {},
      );
      const fmtCost = (v: number) => v.toFixed(4);
      const fmtTokens = (v: number) => v.toLocaleString();
      console.log(`\n${FG_ORANGE}${BOLD}💰 Cost Estimate${RESET}`);
      console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
      console.log(
        `  ${FG_WHITE}This session:${RESET}   ${FG_GREEN}$${fmtCost(result.session_cost_usd)}${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}  Input:${RESET}     $${fmtCost(result.input_cost)} ${DIM}(${fmtTokens(result.total_input_tokens)} tokens)${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}  Output:${RESET}     $${fmtCost(result.output_cost)} ${DIM}(${fmtTokens(result.total_output_tokens)} tokens)${RESET}`,
      );
      console.log(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
      console.log(
        `  ${DIM}model: ${result.model ?? "unknown"} | in $${result.input_price_per_mtok ?? "?"}/M | out $${result.output_price_per_mtok ?? "?"}/M${RESET}\n`,
      );
    } catch (err) {
      console.error(`${FG_RED}Failed to get cost estimate: ${err}${RESET}\n`);
    }
    ctx.rl.prompt();
  },
};

/**
 * Extended subcommands (list|route|budget) live in this private handler —
 * delegation instead of an unreachable duplicate registry entry. The base
 * command and this helper are an inseparable pair: the base delegates the
 * first token here and falls through for model switching and the bare
 * status view.
 */
async function modelExtended(args: string, ctx: CliContext): Promise<void> {
  const modelArgs = args.trim();
  const parts = modelArgs.split(/\s+/);
  const subCmd = parts[0] || "";

  if (subCmd === "list") {
    try {
      const result = await ctx.client.request("modelList");
      console.log(
        `\n${FG_ORANGE}${BOLD}Available Models${RESET} ${DIM}(${result.count})${RESET}\n`,
      );
      for (const m of result.models) {
        const costIn = `$${m.cost_per_1k_input}/1K`;
        const costOut = `$${m.cost_per_1k_output}/1K`;
        const caps = (m.capabilities || []).join(", ");
        console.log(
          `  ${FG_WHITE}${BOLD}${m.name}${RESET}  ${DIM}${m.provider}${RESET}  priority:${m.priority}`,
        );
        console.log(
          `    ${DIM}ctx:${(m.max_tokens / 1000).toFixed(0)}K  in:${costIn}  out:${costOut}${caps ? "  [" + caps + "]" : ""}${RESET}`,
        );
      }
      console.log();
    } catch (err) {
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
    return;
  }

  if (subCmd === "route") {
    const task = parts.slice(1).join(" ");
    if (!task) {
      console.log(
        `\n${FG_YELLOW}Usage: /model route <task description>${RESET}\n`,
      );
      ctx.rl.prompt();
      return;
    }
    try {
      const result = await ctx.client.request<{
        selected_model: string;
        reason: string;
        confidence: number;
      }>("modelRoute", { task });
      console.log(`\n${FG_ORANGE}${BOLD}Model Routing${RESET}\n`);
      console.log(`  ${FG_WHITE}Task:${RESET} ${task}`);
      console.log(
        `  ${FG_WHITE}Model:${RESET} ${FG_GREEN}${result.selected_model}${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}Confidence:${RESET} ${(result.confidence * 100).toFixed(0)}%`,
      );
      console.log(`  ${DIM}${result.reason}${RESET}\n`);
    } catch (err) {
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
    return;
  }

  if (subCmd === "budget") {
    try {
      const result = await ctx.client.request<{
        daily_limit: number;
        monthly_limit: number;
        current_daily: number;
        current_monthly: number;
        remaining_daily: number;
        remaining_monthly: number;
      }>("modelBudget");
      const dailyPct =
        result.daily_limit > 0
          ? ((result.current_daily / result.daily_limit) * 100).toFixed(1)
          : "0";
      const monthlyPct =
        result.monthly_limit > 0
          ? ((result.current_monthly / result.monthly_limit) * 100).toFixed(1)
          : "0";
      console.log(`\n${FG_ORANGE}${BOLD}Budget${RESET}\n`);
      console.log(
        `  ${FG_WHITE}Daily:${RESET}   $${result.current_daily.toFixed(4)} / $${result.daily_limit.toFixed(2)} ${DIM}(${dailyPct}%)${RESET}  ${FG_GREEN}$${result.remaining_daily.toFixed(4)} remaining${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}Monthly:${RESET} $${result.current_monthly.toFixed(4)} / $${result.monthly_limit.toFixed(2)} ${DIM}(${monthlyPct}%)${RESET}  ${FG_GREEN}$${result.remaining_monthly.toFixed(4)} remaining${RESET}\n`,
      );
    } catch (err) {
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
    return;
  }

  // /model alone (existing behavior) — show current model and allow switch
  // falls through to the existing handler below
}

export const modelCommand: CliCommand = {
  name: "/model",
  section: "Conversation",
  description: "Show or switch model: /model [list|route|budget|<name>]",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const modelArg = args.trim();
    // Subcommands (list|route|budget) live in the extended handler —
    // delegation instead of an unreachable duplicate registry entry.
    // Anything else is a model name: fall through to switchModel below.
    if (["list", "route", "budget"].includes(modelArg.split(/\s+/)[0])) {
      await modelExtended(modelArg, ctx);
      ctx.rl.prompt();
      return;
    }
    if (!modelArg) {
      const cfg = loadConfig();
      const profileName = cfg.primary_profile ?? "primary";
      const configModel =
        cfg.model_profiles?.[profileName]?.model ||
        cfg.model ||
        "claude-sonnet-4-20250514";
      const fallbackModels = cfg.fallback_models || [];
      const maxRetries = cfg.max_retries_per_model ?? 2;

      // The daemon owns the truth about the active model (its env and
      // config are its own); the CLI process env is only a fallback.
      let activeModel = configModel;
      let activeFromDaemon = false;
      try {
        const info = await ctx.client.request<any>("session.info", {});
        if (info?.model) {
          activeModel = info.model;
          activeFromDaemon = true;
        }
      } catch {
        /* daemon may not expose session.info — fall back to CLI env */
      }
      if (!activeFromDaemon && process.env.ANTHROPIC_MODEL) {
        activeModel = process.env.ANTHROPIC_MODEL;
      }

      console.log(`\n${FG_ORANGE}${BOLD}Model${RESET}\n`);
      console.log(
        `  ${FG_WHITE}Active:${RESET}   ${FG_GREEN}${activeModel}${RESET}`,
      );
      if (activeFromDaemon && process.env.ANTHROPIC_MODEL) {
        console.log(
          `  ${DIM}(daemon session; CLI env: ${process.env.ANTHROPIC_MODEL})${RESET}`,
        );
      } else if (!activeFromDaemon && process.env.ANTHROPIC_MODEL) {
        console.log(`  ${DIM}(env override, config: ${configModel})${RESET}`);
      }
      console.log(`  ${FG_WHITE}Retries:${RESET}  ${maxRetries} per model`);

      if (fallbackModels.length > 0) {
        console.log();
        console.log(`  ${FG_GRAY}── Fallback Chain ──${RESET}`);
        console.log(
          `  ${FG_CYAN}0${RESET}  ${FG_GREEN}${activeModel}${RESET}  ${DIM}primary${RESET}`,
        );
        fallbackModels.forEach((m: string, i: number) => {
          console.log(`  ${FG_CYAN}${i + 1}${RESET}  ${FG_YELLOW}${m}${RESET}`);
        });
      } else {
        console.log(
          `\n  ${DIM}No fallback models. Edit ~/.kervan/config.json${RESET}`,
        );
      }

      // P2-2: Also fetch richer model config from daemon IPC (key masked)
      try {
        const mc = await ctx.client.request<any>("config.model", {});
        // Shared mask (#465): at most 4 characters revealed, only for long keys.
        const maskKey = (k: unknown) =>
          typeof k === "string" && k !== "" ? maskSecret(k) : "(not set)";
        const p = mc.primary ?? {};
        console.log(`  ${FG_GRAY}── Model Details (config.model) ──${RESET}`);
        console.log(
          `  ${FG_WHITE}Primary:${RESET}       ${FG_GREEN}${p.model ?? "?"}${RESET} ${DIM}(${p.api_type ?? "?"})${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}  Window:${RESET}       ${((p.context_window ?? 0) as number).toLocaleString()} tokens`,
        );
        console.log(
          `  ${FG_WHITE}  Compact at:${RESET}   ${(((p.auto_compact_threshold_ratio ?? 0) as number) * 100).toFixed(0)}%`,
        );
        console.log(
          `  ${FG_WHITE}  Base URL:${RESET}   ${p.base_url ?? "(default)"}`,
        );
        console.log(
          `  ${FG_WHITE}  Key:${RESET}          ${maskKey(p.api_key)}`,
        );
        if (
          mc.fallbacks &&
          Array.isArray(mc.fallbacks) &&
          mc.fallbacks.length > 0
        ) {
          console.log(`  ${FG_GRAY}── Fallback Chain ──${RESET}`);
          mc.fallbacks.forEach((f: any, i: number) => {
            console.log(
              `  ${FG_CYAN}${i + 1}.${RESET} ${f.model ?? "?"} ${DIM}(${f.api_type ?? "?"})${RESET} — window ${((f.context_window ?? 0) as number).toLocaleString()}`,
            );
          });
        }
      } catch {
        /* daemon may not support config.model yet — silent fallback */
      }

      console.log(`\n  ${DIM}Switch: /model <name>${RESET}\n`);
    } else {
      // Switch model
      try {
        const result = await ctx.client.request("switchModel", {
          model: modelArg,
        });
        console.log(
          `\n${FG_GREEN}${BOLD}Switched to ${result.model}${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}Failed to switch model: ${err}${RESET}`);
      }
    }
    ctx.rl.prompt();
    return;
  },
};

export const modelCommands: CliCommand[] = [
  thinkCommand,
  abortCommand,
  debugCommand,
  tokensCommand,
  rateCommand,
  costCommand,
  modelCommand,
];

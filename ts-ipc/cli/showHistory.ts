/**
 * Shared history display — used by the startup auto-load and the /history
 * command. Moved verbatim out of cli.ts (batch-2 extraction) so both call
 * sites render identically.
 */
import type { IpcClient } from "../client.js";
import {
  BOLD,
  DIM,
  FG_BRIGHT_WHITE,
  FG_CYAN,
  FG_GRAY,
  FG_MAGENTA,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  RESET,
} from "../colors.js";
import { sanitizeTerminalText } from "../sanitize.js";
import { replaceSmartuiFences } from "../gateway/formatters/smartuiText.js";

export async function showHistory(client: IpcClient, count: number) {
  try {
    const result = await client.request<{
      messages: any[];
      count: number;
      total: number;
    }>("talkTail", { count });
    if (result.count === 0) return;
    console.log(
      `\n${FG_ORANGE}${BOLD}━━━ History ━━━${RESET} ${DIM}(${result.count} of ${result.total} messages)${RESET}\n`,
    );

    // Track turn numbers for display
    for (let i = 0; i < result.messages.length; i++) {
      const m = result.messages[i];
      // Skip pure tool-result user messages (they're shown inline under assistant tools)
      if (m.role === "user" && m.is_tool_result) continue;

      const ts = m.timestamp
        ? `${DIM}${m.timestamp.slice(11, 19)}${RESET}`
        : "";
      const turnLabel = m.turn ? `${DIM}#${m.turn}${RESET} ` : "";

      if (m.role === "user") {
        const text = m.text || "";
        console.log(`${turnLabel}${ts} ${FG_BRIGHT_WHITE}${BOLD}You${RESET}`);
        // Show full text, indented, wrapped at terminal width
        const lines = text.split("\n");
        for (const line of lines) {
          if (line.trim()) {
            console.log(`    ${FG_WHITE}${sanitizeTerminalText(line)}${RESET}`);
          }
        }
      } else if (m.role === "assistant") {
        // Degrade smartui before the line split (#889 review): a stored spec
        // must not print as raw JSON on the history view either.
        const text = replaceSmartuiFences(m.text || "");
        const cost = m.cost_usd ? `$${Number(m.cost_usd).toFixed(4)}` : "";
        const dur = m.duration_ms
          ? `${(m.duration_ms / 1000).toFixed(1)}s`
          : "";
        const usage = m.usage;
        const tokenInfo = usage
          ? `${FG_CYAN}${usage.input_tokens || 0}in/${usage.output_tokens || 0}out${usage.cache_read_input_tokens ? ` (${usage.cache_read_input_tokens}cache)` : ""}${RESET}`
          : "";
        const stats = [cost, dur, tokenInfo].filter(Boolean).join(" · ");

        const toolBadge =
          m.tools && m.tools.length > 0
            ? ` ${FG_MAGENTA}[${m.tools.length} tool${m.tools.length > 1 ? "s" : ""}]${RESET}`
            : "";

        console.log(
          `${turnLabel}${ts} ${FG_ORANGE}${BOLD}BC${RESET}${toolBadge} ${stats ? `${DIM}${stats}${RESET}` : ""}`,
        );

        // Show full assistant text, indented
        if (text.trim()) {
          const lines = text.split("\n");
          for (const line of lines) {
            console.log(`    ${sanitizeTerminalText(line)}`);
          }
        }

        // Show tool call details with results
        if (m.tools && m.tools.length > 0) {
          for (const t of m.tools) {
            const toolName = sanitizeTerminalText(t.name || "");
            const detail = sanitizeTerminalText(t.detail || "");
            console.log(
              `    ${FG_MAGENTA}├─ ${toolName}${RESET}${detail ? ` ${DIM}${detail}${RESET}` : ""}`,
            );
            // Show tool result if available (truncated to ~500 chars for readability)
            if (t.result) {
              const resultStr =
                typeof t.result === "string"
                  ? t.result
                  : JSON.stringify(t.result, null, 2);
              const cleanResultStr = sanitizeTerminalText(resultStr);
              const resultLines = cleanResultStr.split("\n").slice(0, 15); // Max 15 lines
              for (const rl of resultLines) {
                console.log(`    ${FG_GRAY}│  ${rl.slice(0, 120)}${RESET}`);
              }
              if (
                cleanResultStr.split("\n").length > 15 ||
                cleanResultStr.length > 1800
              ) {
                console.log(
                  `    ${FG_GRAY}│  ... (${cleanResultStr.length} chars total)${RESET}`,
                );
              }
            }
          }
        }
      } else if (m.role === "system") {
        console.log(`  ${ts} ${DIM}[system]${RESET}`);
      }

      // Add separator between turns
      if (i < result.messages.length - 1) {
        console.log();
      }
    }
    console.log(`\n${DIM}${"─".repeat(50)}${RESET}\n`);
  } catch (err) {
    console.error(`${FG_RED}${err}${RESET}`);
  }
}

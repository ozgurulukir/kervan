import { replaceSmartuiFences } from "kervan-ipc/gateway";

/** How 💭 Thought previews are emitted across thinking→assistant transitions. */
export type ThinkingPreviewMode = "off" | "capped" | "all";

/**
 * Map the KERVAN_TG_THINKING env value onto a preview policy:
 * "off" → never send; "all" → old behavior (every transition);
 * anything else (unset, "first", garbage) → capped at one per turn.
 */
export function resolveThinkingPreviewMode(
  raw: string | undefined,
): ThinkingPreviewMode {
  if (raw === "off") return "off";
  if (raw === "all") return "all";
  return "capped";
}

const PREVIEW_CHARS = 200;

/**
 * Owns the 💭 Thought flush policy for thinking→assistant transitions (#677, #898).
 */
export function createThinkingPreviewFlusher(deps: {
  mode: ThinkingPreviewMode;
  sendMessage: (
    chatId: number,
    text: string,
    options?: Record<string, unknown>,
  ) => Promise<unknown>;
  hasPendingResolver: (chatId: number) => boolean;
  clearAccumulator: (chatId: number) => void;
}) {
  const sentThisTurn = new Set<number>();
  return {
    beginTurn(chatId: number): void {
      sentThisTurn.delete(chatId);
    },
    endTurn(chatId: number): void {
      sentThisTurn.delete(chatId);
    },
    isSent(chatId: number): boolean {
      return sentThisTurn.has(chatId);
    },
    async flush(chatId: number, acc: string | undefined): Promise<void> {
      if (!acc || acc.length === 0) return;
      if (!deps.hasPendingResolver(chatId)) {
        deps.clearAccumulator(chatId);
        return;
      }
      if (deps.mode === "off") {
        deps.clearAccumulator(chatId);
        return;
      }
      if (deps.mode === "capped" && sentThisTurn.has(chatId)) {
        deps.clearAccumulator(chatId);
        return;
      }
      const clean = replaceSmartuiFences(acc);
      const thinkLen = Math.round(clean.length / 4);
      const preview =
        clean.length > PREVIEW_CHARS
          ? clean.slice(0, PREVIEW_CHARS) + "…"
          : clean;
      if (deps.mode === "capped") sentThisTurn.add(chatId);
      deps.clearAccumulator(chatId); // Claim budget before network I/O (#677).
      try {
        await deps.sendMessage(
          chatId,
          `💭 <i>Thought (${thinkLen}tok)</i>\n<blockquote>${preview.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")}</blockquote>`,
          { parse_mode: "HTML" },
        );
      } catch {}
    },
  };
}

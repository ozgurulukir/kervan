/**
 * Web Gateway Command Interceptor & Dispatcher.
 *
 * Intercepts typed slash commands pre-LLM, dispatches them through the shared
 * GatewayCommandBridge with markdown formatting, and returns formatted responses
 * directly to the WebSocket client as streaming assistant chunks + completion.
 * Unknown slash commands return an explicit notice and are never forwarded to the LLM.
 */
import {
  GatewayCommandBridge,
  isRegisteredCommand,
  parseCommand,
  markdownFormatter,
  type GatewaySessionState,
  type IpcTarget,
} from "kervan-ipc/gateway";
import type { WebSocket } from "ws";
import { CLOSE_QUIT, QUIT_REASON } from "./wsReject.js";

export interface SlashCommandContext {
  prompt: string;
  ipc: IpcTarget;
  control?: IpcTarget;
  ws: WebSocket;
  sessionId?: string;
  /**
   * One per WebSocket connection (created in server.ts next to
   * `sharedSessionId`): keeps /projects /home /back navigation state
   * alive across the per-dispatch bridge instances.
   */
  sessionState?: GatewaySessionState;
}

/**
 * Checks whether the prompt is a slash command.
 */
export function isSlashCommand(text: unknown): boolean {
  return typeof text === "string" && text.trim().startsWith("/");
}

/**
 * Handles a slash command pre-LLM.
 * Returns true if the message was handled as a slash command, false otherwise.
 */
export async function handleSlashCommand(
  ctx: SlashCommandContext,
): Promise<boolean> {
  const trimmed = typeof ctx.prompt === "string" ? ctx.prompt.trim() : "";
  if (!trimmed.startsWith("/")) return false;

  const parsed = parseCommand(trimmed);
  const cmdName = parsed ? parsed.command : trimmed.split(/\s+/)[0];

  let reply = "";
  let success = true;

  if (parsed && isRegisteredCommand(parsed.command)) {
    try {
      const bridge = new GatewayCommandBridge(
        ctx.ipc,
        markdownFormatter,
        ctx.sessionId || "home",
        ctx.sessionState,
      );
      const res = await bridge.dispatch(
        parsed.command,
        parsed.args,
        ctx.control,
        { isPrivateChat: true, transport: "web" },
      );
      reply = res ?? `Command \`${cmdName}\` completed with no output.`;
    } catch (err: any) {
      reply = `❌ **Command error:** ${err?.message || String(err)}`;
      success = false;
    }
  } else {
    reply = `❌ **Unknown command:** \`${cmdName}\`\n\nType \`/help\` to view all available commands.`;
    success = false;
  }

  // Deliver the formatted response to the web client
  if (ctx.ws.readyState === 1 /* WebSocket.OPEN */) {
    ctx.ws.send(
      JSON.stringify({
        type: "stream",
        data: {
          type: "assistant_chunk",
          content: reply,
        },
      }),
    );
    ctx.ws.send(
      JSON.stringify({
        type: "stream",
        data: {
          type: "result",
          total_tokens: 0,
          total_cost_usd: 0,
        },
      }),
    );
    ctx.ws.send(
      JSON.stringify({
        type: "submitDone",
        data: { success },
      }),
    );
    if (parsed?.command === "/quit") {
      // The reason is what makes the client park instead of reconnecting: on its
      // own, `1000` is also how a proxy hangs up (#783). Both constants live in
      // `wsReject.ts` so `public/closeCodes.js` can be asserted against them.
      ctx.ws.close(CLOSE_QUIT, QUIT_REASON);
    }
  }

  return true;
}

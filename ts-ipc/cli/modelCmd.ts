/**
 * `kervan model <list|set <session> <model>>` one-shot CLI (#925).
 * Targets any live daemon session by id from the shell, or inspects the model catalog.
 */
import * as fs from "node:fs";
import { IpcClient } from "../client.js";
import { JSONRPC_SESSION_MUTATION_BUSY } from "../protocol.js";
import {
  connectUntilClosed,
  fsProbeSupported,
  resolveDaemonConnectPath,
} from "../platform.js";

export const modelHelp =
  `\nkervan model — inspect models or switch a session's active model\n\n` +
  `USAGE:\n` +
  `  kervan model list [--json]\n` +
  `  kervan model set <session_id> <model>\n\n` +
  `Target any live session from \`kervan sessions\` without attaching a TUI.\n` +
  `Busy sessions refuse the switch (JSONRPC_SESSION_MUTATION_BUSY, -32002) and report their active model.\n`;

export type ModelCliAction =
  | { kind: "list"; json: boolean }
  | { kind: "set"; sessionId: string; model: string }
  | { kind: "help" }
  | { kind: "error"; message: string };

export function parseModelCliArgs(args: readonly string[]): ModelCliAction {
  if (args.length === 0 || args[0] === "--help" || args[0] === "-h") {
    return { kind: "help" };
  }
  const sub = args[0];
  if (sub === "list") {
    const unknownFlag = args.slice(1).find((a) => a !== "--json");
    if (unknownFlag) {
      return {
        kind: "error",
        message: `Unknown option '${unknownFlag}' for 'kervan model list'.`,
      };
    }
    return { kind: "list", json: args.includes("--json") };
  }
  if (sub === "set") {
    const flag = args.slice(1).find((a) => a.startsWith("-"));
    if (flag) {
      return {
        kind: "error",
        message: `Unknown option '${flag}' for 'kervan model set'.`,
      };
    }
    const rest = args
      .slice(1)
      .map((a) => a.trim())
      .filter(Boolean);
    if (rest.length < 2) {
      return {
        kind: "error",
        message: "Usage: kervan model set <session_id> <model>",
      };
    }
    return { kind: "set", sessionId: rest[0], model: rest[1] };
  }
  return {
    kind: "error",
    message: `Unknown model subcommand '${sub}'. Use 'list' or 'set'.`,
  };
}

export async function runModelCommand(args: string[]): Promise<number> {
  const parsed = parseModelCliArgs(args);
  if (parsed.kind === "help") {
    console.log(modelHelp);
    return 0;
  }
  if (parsed.kind === "error") {
    console.error(parsed.message);
    return 2;
  }

  const socketPath = resolveDaemonConnectPath(process.cwd());
  if (fsProbeSupported() && !fs.existsSync(socketPath)) {
    console.error("No running daemon found. Start one with: kervan");
    return 1;
  }
  const client = new IpcClient({ requestTimeoutMs: 10_000 });
  try {
    if (!(await connectUntilClosed(client, socketPath))) {
      console.error("No running daemon found. Start one with: kervan");
      return 1;
    }
    await client.request("initialize", {
      cwd: process.cwd(),
      settings: {},
      protocol_version: "1",
      shared_session_id: "default",
    });

    if (parsed.kind === "list") {
      const res = await client.request<{
        models: Array<Record<string, unknown>>;
        count: number;
      }>("modelList");
      if (parsed.json) {
        console.log(JSON.stringify(res, null, 2));
      } else {
        console.log(`Available Models (${res.count}):`);
        for (const m of res.models) {
          console.log(`  ${String(m.name)}  (${String(m.provider)})`);
        }
      }
      return 0;
    }

    const res = await client.request<{
      switched?: boolean;
      model: string;
      session_id?: string;
    }>("switchModel", { model: parsed.model, session_id: parsed.sessionId });
    console.log(
      `Switched session ${res.session_id ?? parsed.sessionId} to ${res.model}`,
    );
    return 0;
  } catch (err: unknown) {
    const rpcErr = err as {
      code?: unknown;
      message?: unknown;
      data?: { current_model?: string | null };
    } | null;
    if (
      rpcErr &&
      typeof rpcErr === "object" &&
      rpcErr.code === JSONRPC_SESSION_MUTATION_BUSY
    ) {
      const msg =
        err instanceof Error ? err.message : String(rpcErr.message ?? err);
      const cur =
        rpcErr.data?.current_model && !msg.includes("current_model=")
          ? ` (current_model=${rpcErr.data.current_model})`
          : "";
      console.error(`Failed to switch model: ${msg}${cur}`);
      return 1;
    }
    console.error(
      `Failed to run model command: ${err instanceof Error ? err.message : String(err)}`,
    );
    return 1;
  } finally {
    client.disconnect();
  }
}

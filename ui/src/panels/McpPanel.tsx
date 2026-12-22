/**
 * MCP servers panel (#1239, successor of the MCP half of
 * `panels.js` #726).
 *
 * Self-fetching over the `Transport`: `listMcpServers` on mount and
 * after each refresh (2 s relist, as legacy), `mcpRefresh {server}`
 * per row or for all servers. The relist timer and the frame
 * subscription are released in `onCleanup`.
 */
import { For, Show, createSignal, onCleanup } from "solid-js";
import type { Transport } from "../transport/types";
import {
  MCP_RELIST_MS,
  mcpRefreshStatus,
  mcpRowModel,
  mcpServersOf,
  type McpServer,
} from "./panels";
import { onRpcResult, sendRpc } from "./panelTransport";

export function McpPanel(props: { transport: Transport }) {
  const [servers, setServers] = createSignal<McpServer[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [status, setStatus] = createSignal("");

  let relistTimer: unknown = null;
  const clearRelist = (): void => {
    if (relistTimer != null) {
      clearTimeout(relistTimer as ReturnType<typeof setTimeout>);
      relistTimer = null;
    }
  };

  const off = onRpcResult(props.transport, "listMcpServers", (data) => {
    setServers(mcpServersOf(data));
    setLoaded(true);
  });
  sendRpc(props.transport, "listMcpServers");
  onCleanup(() => {
    clearRelist();
    off();
  });

  const refresh = (name: string | null): void => {
    sendRpc(props.transport, "mcpRefresh", { server: name });
    setStatus(mcpRefreshStatus(name));
    clearRelist();
    relistTimer = setTimeout(() => {
      relistTimer = null;
      sendRpc(props.transport, "listMcpServers");
    }, MCP_RELIST_MS);
  };

  return (
    <div class="mcp-panel">
      <Show
        when={loaded() && servers().length > 0}
        fallback={
          <div class="panel-empty">
            {loaded() ? "No MCP servers configured" : "Loading..."}
          </div>
        }
      >
        <For each={servers()}>
          {(server, index) => {
            const row = mcpRowModel(server);
            return (
              <div class="panel-item">
                <div class="panel-item-text">
                  <div class="panel-row-head">
                    <span class="panel-item-title">
                      <span style={{ color: row.color }}>{"\u25CF"}</span>{" "}
                      <span>{row.name}</span>
                    </span>
                    <span class="panel-badges">
                      <Show when={row.serverType}>
                        <span class="panel-pill">{row.serverType}</span>
                      </Show>
                      <Show when={row.source}>
                        <span class="panel-pill">{row.source}</span>
                      </Show>
                    </span>
                  </div>
                  <Show when={row.target}>
                    <div class="panel-item-id panel-mono">{row.target}</div>
                  </Show>
                  <Show when={row.meta}>
                    <div class="panel-item-id">{row.meta}</div>
                  </Show>
                </div>
                <div class="panel-item-actions">
                  <button
                    type="button"
                    class="btn-secondary"
                    data-action="mcp-refresh"
                    data-id={index()}
                    onClick={() => refresh(row.name || null)}
                  >
                    Refresh
                  </button>
                </div>
              </div>
            );
          }}
        </For>
      </Show>
      <div class="mcp-refresh-all">
        <button
          type="button"
          class="btn-secondary"
          onClick={() => refresh(null)}
        >
          Refresh All
        </button>
        <span class="panel-item-dim">{status()}</span>
      </div>
    </div>
  );
}

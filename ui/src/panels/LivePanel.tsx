/**
 * Live sessions & daemon-health panel (#1239, successor of
 * `livePanel.js` #804).
 *
 * Strictly observational: sends only `sessionsList` over the
 * `Transport`, polls every 3 s while mounted (the host mounts the
 * panel only while it is open), and renders every field as text.
 * The subscription and poll timer are released in `onCleanup`.
 */
import { For, Show, createMemo, createSignal, onCleanup } from "solid-js";
import type { Transport } from "../transport/types";
import {
  LIVE_POLL_MS,
  liveDataOf,
  liveSessionsOf,
  liveSummaryModel,
  sessionRowModel,
  type LiveData,
} from "./live";
import { onRpcResult, sendRpc } from "./panelTransport";

export function LivePanel(props: { transport: Transport }) {
  const [data, setData] = createSignal<LiveData>({});
  const [loaded, setLoaded] = createSignal(false);

  const off = onRpcResult(props.transport, "sessionsList", (reply) => {
    setData(liveDataOf(reply));
    setLoaded(true);
  });
  const fetchNow = (): void => {
    sendRpc(props.transport, "sessionsList", {});
  };
  fetchNow();
  const pollTimer = setInterval(fetchNow, LIVE_POLL_MS);
  onCleanup(() => {
    clearInterval(pollTimer);
    off();
  });

  const summary = createMemo(() => liveSummaryModel(data()));
  const sessions = createMemo(() => liveSessionsOf(data()));

  return (
    <div class="live-panel">
      <Show
        when={loaded()}
        fallback={<div class="empty-msg">Loading live sessions...</div>}
      >
        <div class="live-summary">
          <strong>{summary().liveSessions}</strong> live {"\u00B7"}{" "}
          <strong>{summary().attachedClients}</strong> clients {"\u00B7"} uptime{" "}
          {summary().uptimeS}s
          <Show when={summary().stalledCount > 0}>
            {" "}
            {"\u00B7"}{" "}
            <span class="live-stalled">{summary().stalledCount} stalled</span>
          </Show>
          <Show when={summary().processBits}>
            <br />
            {summary().processBits}
          </Show>
        </div>
        <Show
          when={sessions().length > 0}
          fallback={<div class="empty-msg">No active sessions.</div>}
        >
          <For each={sessions()}>
            {(s) => {
              const row = sessionRowModel(s);
              return (
                <div class="panel-item">
                  <div class="live-row-head">
                    <span>
                      <strong>{row.sessionId}</strong>{" "}
                      <span class="live-kind">({row.kind})</span>
                    </span>
                    <span style={{ color: row.badgeColor }} class="live-state">
                      {row.stateLabel}
                    </span>
                  </div>
                  <div class="live-row-meta">
                    {row.cwd}
                    <Show when={row.model}>
                      {" "}
                      {"\u00B7"} {row.model}
                    </Show>
                    <br />
                    Clients: {row.clients} {"\u00B7"} Usage: {row.usage}
                    <Show when={row.turnStartedAt}>
                      {" "}
                      {"\u00B7"} Turn started: {row.turnStartedAt}
                    </Show>
                    <Show when={row.lastProgressAt}>
                      {" "}
                      {"\u00B7"} Progress: {row.lastProgressAt}
                    </Show>
                    <Show when={row.busyDetail}>
                      {" "}
                      {"\u00B7"} {row.busyDetail}
                    </Show>
                  </div>
                </div>
              );
            }}
          </For>
        </Show>
        <Show when={summary().truncatedNote}>
          {(note) => <div class="live-truncated">{note()}</div>}
        </Show>
      </Show>
    </div>
  );
}

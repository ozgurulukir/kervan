/**
 * Mailbox health view (#1239): peer depth/capacity bars and journal
 * counters from a `mailbox.health` reply. Malformed replies render
 * the legacy "unavailable" lines instead of throwing.
 */
import { For, Show, createMemo } from "solid-js";
import { IconAlertTriangle } from "../components/Icons";
import {
  journalStatModels,
  peerHealthModel,
  type MailboxHealth,
} from "./mailboxHealth";

export function MailboxHealthView(props: {
  health: MailboxHealth | null;
  error?: string | null;
}) {
  return (
    <div class="mailbox-health">
      <Show
        when={!props.error}
        fallback={
          <div class="mailbox-empty">
            <IconAlertTriangle size={13} class="kv-inline-icon" /> {props.error}
          </div>
        }
      >
        <Show
          when={props.health}
          fallback={
            <div class="mailbox-empty">
              Health unavailable (malformed response).
            </div>
          }
        >
          {(health) => {
            const stats = createMemo(() =>
              journalStatModels(health().journalStats),
            );
            return (
              <>
                <h4>Peer depth &amp; capacity</h4>
                <Show
                  when={(health().peers ?? []).length > 0}
                  fallback={
                    <div class="mailbox-empty">
                      No mesh peers with mailbox state.
                    </div>
                  }
                >
                  <For each={health().peers ?? []}>
                    {(peer) => {
                      const row = peerHealthModel(peer);
                      return (
                        <div class="mailbox-peer">
                          <div class="mailbox-peer-name">
                            {row.name}
                            <Show when={row.tier}>
                              {" "}
                              <span class="mailbox-row-type">({row.tier})</span>
                            </Show>
                          </div>
                          <div class="mailbox-bar">
                            <div style={{ width: row.percent + "%" }} />
                          </div>
                          <div class="mailbox-bar-label">
                            {"inbox " +
                              row.depth +
                              "/" +
                              row.capacity +
                              " \u00B7 outbound " +
                              row.outbound +
                              " pending \u00B7 drops: " +
                              row.drops}
                          </div>
                        </div>
                      );
                    }}
                  </For>
                </Show>
                <h4>Journal counters</h4>
                <Show
                  when={health().journalStats}
                  fallback={
                    <div class="mailbox-empty">
                      journal_stats missing from response.
                    </div>
                  }
                >
                  <div class="mailbox-stats-grid">
                    <For each={stats()}>
                      {(stat) => (
                        <div class="mailbox-stat">
                          {stat.label}
                          <b class={stat.tone}>{stat.value}</b>
                        </div>
                      )}
                    </For>
                  </div>
                </Show>
              </>
            );
          }}
        </Show>
      </Show>
    </div>
  );
}

/**
 * Mailbox folder list (#1239): rows for the active folder with
 * attestation badges, or the legacy empty/error lines. Split from
 * `MailboxPanel.tsx` to keep each module inside the 200-line budget.
 */
import { For, Show } from "solid-js";
import { mailboxRowModel, type MailboxMessage } from "./mailbox";

export function MailboxList(props: {
  messages: readonly MailboxMessage[] | null;
  folder: string;
  selectedId: string | null;
  errorText: string | null;
  onSelect: (message: MailboxMessage) => void;
}) {
  return (
    <div class="mailbox-list">
      <Show
        when={props.messages}
        fallback={
          <div class="mailbox-empty">
            {props.errorText
              ? "\u26A0 " + props.errorText
              : "No data for this folder yet."}
          </div>
        }
      >
        <Show
          when={(props.messages ?? []).length > 0}
          fallback={
            <div class="mailbox-empty">
              {props.errorText
                ? "\u26A0 " + props.errorText
                : "No messages in this folder."}
            </div>
          }
        >
          <For each={props.messages ?? []}>
            {(message) => {
              const row = mailboxRowModel(message, props.folder);
              return (
                <div
                  class={
                    "mailbox-row" +
                    (row.id && row.id === props.selectedId ? " selected" : "")
                  }
                  data-mid={row.id}
                  onClick={() => props.onSelect(message)}
                >
                  <div class="mailbox-row-top">
                    <span class="mailbox-row-from">
                      {row.from} {"\u2192"} {row.to}
                    </span>
                    <span class={"mailbox-att " + row.attestationCls}>
                      {row.attestation}
                    </span>
                  </div>
                  <div class="mailbox-row-sub">
                    <span class="mailbox-row-time">{row.createdAt}</span>
                    <span class="mailbox-row-type">{row.type}</span>
                    <Show when={row.via}>
                      <span class="mailbox-row-type">{row.via}</span>
                    </Show>
                  </div>
                </div>
              );
            }}
          </For>
        </Show>
      </Show>
    </div>
  );
}

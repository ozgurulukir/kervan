/**
 * Mailbox folder list (#1239): rows for the active folder with
 * attestation badges, or the legacy empty/error lines. Split from
 * `MailboxPanel.tsx` to keep each module inside the 200-line budget.
 */
import { For, Show } from "solid-js";
import { mailboxRowModel, type MailboxMessage } from "./mailbox";

function shortNode(raw: string): string {
  const m = raw.match(
    /^(urn:kervan:node:)([0-9a-f]{8})[0-9a-f]+([0-9a-f]{6})$/i,
  );
  if (m) return `node:${m[2]}\u2026${m[3]}`;
  return raw.length > 32 ? raw.slice(0, 14) + "\u2026" + raw.slice(-10) : raw;
}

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
                  role="button"
                  tabindex={0}
                  onClick={() => props.onSelect(message)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      props.onSelect(message);
                    }
                  }}
                >
                  <div class="mailbox-row-top">
                    <span
                      class="mailbox-row-from"
                      title={row.from + " \u2192 " + row.to}
                    >
                      {shortNode(row.from)} {"\u2192"} {shortNode(row.to)}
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

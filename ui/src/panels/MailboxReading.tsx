/**
 * Mailbox reading pane (#1239): provenance strip, message meta,
 * thread box, and payload for the selected message. Split from
 * `MailboxPanel.tsx` to keep each module inside the 200-line
 * budget. Thread rows for the open message show the summary only
 * (its payload already renders below the thread box).
 */
import { For, Show } from "solid-js";
import { IconMessageSquare } from "../components/Icons";
import {
  threadRowModel,
  type MailboxDetailModel,
  type MailboxMessage,
} from "./mailbox";
import { SELECTION_RETIRED_TEXT } from "./mailboxHealth";
import type { ProvenanceModel } from "./mailboxText";

export function ProvenanceStrip(props: { model: ProvenanceModel }) {
  const m = props.model;
  return (
    <div class="mailbox-provenance">
      <span>
        peer: <b>{m.peer}</b>
      </span>
      <span>
        alias: <b>{m.alias}</b>
      </span>
      <span>
        tier: <b>{m.tier}</b>
      </span>
      <span>
        attestation:{" "}
        <b class={"mailbox-att " + m.attestationCls}>{m.attestation}</b>
      </span>
    </div>
  );
}

export function MailboxReading(props: {
  model: MailboxDetailModel | null;
  thread: readonly MailboxMessage[] | null;
  selectedId: string | null;
  retired: boolean;
  onViewThread: (correlationId: string) => void;
}) {
  return (
    <div class="mailbox-reading">
      <Show
        when={props.model}
        fallback={
          <div class="mailbox-empty">
            {props.retired
              ? SELECTION_RETIRED_TEXT
              : "Select a message to read it."}
          </div>
        }
      >
        {(model) => (
          <>
            <ProvenanceStrip model={model().provenance} />
            <div class="mailbox-msg-meta">
              from: <b>{model().from}</b>
              <br />
              to: <b>{model().to}</b>
              <br />
              type: {model().type} {"\u00B7"} created: {model().createdAt}{" "}
              {"\u00B7"} expires: {model().expiresAt}
              <Show when={model().queuedVia}>
                {" "}
                {"\u00B7"} queued via {model().queuedVia}
              </Show>
              <Show when={model().artifact}>
                <br />
                artifact: {model().artifact}
              </Show>
            </div>
            <Show when={model().correlationId}>
              <button
                type="button"
                class="mailbox-btn"
                onClick={() => props.onViewThread(model().correlationId)}
              >
                <IconMessageSquare size={12} class="kv-inline-icon" /> View
                thread
              </button>
            </Show>
            <div class="mailbox-thread-box">
              <Show when={props.thread}>
                {(msgs) => (
                  <>
                    <div class="mailbox-thread-head">
                      <IconMessageSquare size={12} class="kv-inline-icon" />{" "}
                      {"Thread (" +
                        msgs().length +
                        " message" +
                        (msgs().length === 1 ? "" : "s") +
                        ", grouped by correlation_id)"}
                    </div>
                    <For each={msgs()}>
                      {(tm) => {
                        const t = threadRowModel(tm, props.selectedId);
                        return (
                          <div class="mailbox-thread-item">
                            <ProvenanceStrip model={t.provenance} />
                            <div class="mailbox-msg-meta">
                              {t.from} {"\u2192"} {t.to} {"\u00B7"}{" "}
                              {t.createdAt} {"\u00B7"} {t.type}
                            </div>
                            <Show when={t.payload !== null}>
                              <div class="mailbox-msg-payload">{t.payload}</div>
                            </Show>
                          </div>
                        );
                      }}
                    </For>
                  </>
                )}
              </Show>
            </div>
            <div class="mailbox-msg-payload">{model().payload}</div>
          </>
        )}
      </Show>
    </div>
  );
}

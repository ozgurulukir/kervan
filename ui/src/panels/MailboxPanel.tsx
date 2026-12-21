/**
 * Mesh mailbox oversight panel (#1239, successor of
 * `mailboxPanel.js` #770/#186).
 *
 * Requests are `{action:"mailbox", method}` frames over the
 * `Transport`; replies (`mailboxResult`) route by method to the
 * folder list, reading pane, thread box, or health view. Polls
 * every 10 s while mounted; the subscription and timer are
 * released in `onCleanup`. A selection whose message vanished
 * from every folder (in-memory journal cleared on restart) is
 * retired instead of leaving a dead payload pane behind.
 */
import { For, Show, createMemo, createSignal, onCleanup } from "solid-js";
import type { Transport } from "../transport/types";
import {
  MAILBOX_FOLDERS,
  MAILBOX_POLL_MS,
  mailboxDetailModel,
  type MailboxFolder,
  type MailboxMessage,
} from "./mailbox";
import {
  mailboxFoldersOf,
  mailboxHealthOf,
  shouldRetireSelection,
  type MailboxFolders,
  type MailboxHealth,
} from "./mailboxHealth";
import { asArray, asRecord } from "./model";
import { MailboxHealthView } from "./MailboxHealthView";
import { MailboxList } from "./MailboxList";
import { MailboxReading } from "./MailboxReading";
import { onMailboxResult, sendMailbox } from "./panelTransport";

export function MailboxPanel(props: { transport: Transport }) {
  const [folder, setFolder] = createSignal<MailboxFolder>("inbox");
  const [folders, setFolders] = createSignal<MailboxFolders | null>(null);
  const [selectedId, setSelectedId] = createSignal<string | null>(null);
  const [detail, setDetail] = createSignal<MailboxMessage | null>(null);
  const [thread, setThread] = createSignal<MailboxMessage[] | null>(null);
  const [health, setHealth] = createSignal<MailboxHealth | null>(null);
  const [badge, setBadge] = createSignal<{ cls: string; text: string }>({
    cls: "",
    text: "Loading\u2026",
  });
  const [errorText, setErrorText] = createSignal<string | null>(null);
  const [retired, setRetired] = createSignal(false);

  const refresh = (): void => {
    setBadge({ cls: "", text: "Loading\u2026" });
    const sent =
      folder() === "health"
        ? sendMailbox(props.transport, "mailbox.health")
        : sendMailbox(props.transport, "mailbox.list");
    if (!sent) {
      setBadge({ cls: "err", text: "Offline" });
      setErrorText("Offline \u2014 daemon not connected.");
    }
  };

  const off = onMailboxResult(props.transport, (frame) => {
    if (frame.error) {
      setBadge({ cls: "err", text: "Error" });
      setErrorText(String(frame.error));
      return;
    }
    setBadge({ cls: "ok", text: "Live" });
    setErrorText(null);
    const data = frame.data;
    if (frame.method === "mailbox.list") {
      const next = mailboxFoldersOf(data);
      setFolders(next);
      if (shouldRetireSelection(next, selectedId())) {
        setSelectedId(null);
        setDetail(null);
        setThread(null);
        setRetired(true);
      }
    } else if (frame.method === "mailbox.detail") {
      const message = asRecord(data)?.message;
      setDetail(asRecord(message) ? (message as MailboxMessage) : null);
    } else if (frame.method === "mailbox.thread") {
      setThread(
        asArray(asRecord(data)?.messages).filter(
          (m): m is MailboxMessage => asRecord(m) !== null,
        ),
      );
    } else if (frame.method === "mailbox.health") {
      setHealth(mailboxHealthOf(data));
    }
  });
  refresh();
  const pollTimer = setInterval(refresh, MAILBOX_POLL_MS);
  onCleanup(() => {
    clearInterval(pollTimer);
    off();
  });

  const activeMessages = createMemo<MailboxMessage[] | null>(() => {
    const all = folders();
    if (!all) return null;
    return all[folder()] ?? null;
  });
  const detailModel = createMemo(() =>
    detail() ? mailboxDetailModel(detail() as MailboxMessage) : null,
  );

  const viewThread = (correlationId: string): void => {
    sendMailbox(props.transport, "mailbox.thread", {
      correlation_id: correlationId,
    });
  };

  const selectMessage = (message: MailboxMessage): void => {
    setSelectedId(
      typeof message.messageId === "string" ? message.messageId : null,
    );
    setDetail(message);
    setRetired(false);
    setThread(null);
    if (typeof message.correlationId === "string" && message.correlationId)
      viewThread(message.correlationId);
  };

  const chooseFolder = (next: MailboxFolder): void => {
    setFolder(next);
    setErrorText(null);
    setBadge({ cls: "", text: "Loading\u2026" });
    if (next === "health") sendMailbox(props.transport, "mailbox.health");
    else sendMailbox(props.transport, "mailbox.list");
  };

  return (
    <div class="mailbox-panel">
      <div class="mailbox-head">
        <For each={MAILBOX_FOLDERS}>
          {(name) => (
            <button
              type="button"
              class={"mailbox-tab" + (folder() === name ? " active" : "")}
              data-folder={name}
              onClick={() => chooseFolder(name)}
            >
              {name}
            </button>
          )}
        </For>
        <span class={"mailbox-badge " + badge().cls}>{badge().text}</span>
        <button type="button" class="mailbox-btn" onClick={refresh}>
          Refresh
        </button>
      </div>
      <Show
        when={folder() === "health"}
        fallback={
          <div class="mailbox-panes">
            <MailboxList
              messages={activeMessages()}
              folder={folder()}
              selectedId={selectedId()}
              errorText={errorText()}
              onSelect={selectMessage}
            />
            <MailboxReading
              model={detailModel()}
              thread={thread()}
              selectedId={selectedId()}
              retired={retired()}
              onViewThread={viewThread}
            />
          </div>
        }
      >
        <MailboxHealthView health={health()} error={errorText()} />
      </Show>
    </div>
  );
}

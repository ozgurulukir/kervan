import { For, Show, createEffect } from "solid-js";
import { KervanMark } from "../../components/Icons";
import type { ChatController } from "../controller";
import { STREAM_STICK_THRESHOLD_PX, isNearBottom } from "../streamUx";
import type { ChatTab } from "../types";
import { IconBan } from "../../components/Icons";
import { TranscriptRow } from "./TranscriptRow";

const EMPTY_SUGGESTIONS = [
  "Summarize what this project does and how it is structured.",
  "Show me the current git status and recent changes.",
  "List the tools and skills available in this session.",
  "Explain the last error or failing check you can find.",
];

export interface TranscriptProps {
  controller: ChatController;
  tab: ChatTab;
  onOpenHistory?: () => void;
  onSuggestion?: (text: string) => void;
  onShowDiff?: (title: string, diff: string) => void;
  onShowImage?: (src: string) => void;
}

export function Transcript(props: TranscriptProps) {
  let container: HTMLDivElement | undefined;
  let stick = true;

  const hasPendingPrompt = () =>
    props.tab.rows.some(
      (row) =>
        row.kind === "assistant" &&
        row.blocks.some(
          (block) =>
            (block.kind === "permission" &&
              block.card.decision === undefined) ||
            (block.kind === "trust" && block.card.decided === undefined),
        ),
    );
  const busy = () => props.tab.isBusy && !hasPendingPrompt();
  const retryOffer = () => {
    const offer = props.controller.state.retryOffer;
    if (!offer) return null;
    return offer.cwd === null || offer.cwd === props.tab.cwd ? offer : null;
  };

  createEffect(() => {
    const scrollKey =
      props.tab.rows.length +
      ":" +
      props.tab.currentText.length +
      ":" +
      String(props.tab.isStreaming);
    if (!scrollKey || !stick || !container) return;
    queueMicrotask(() => {
      if (container) container.scrollTop = container.scrollHeight;
    });
  });

  return (
    <div
      ref={container}
      class="tab-messages"
      role="log"
      aria-live="polite"
      aria-relevant="additions"
      aria-label="Conversation"
      tabindex="0"
      aria-busy={busy() ? "true" : undefined}
      onScroll={(event) => {
        stick = isNearBottom(
          {
            scrollHeight: event.currentTarget.scrollHeight,
            scrollTop: event.currentTarget.scrollTop,
            clientHeight: event.currentTarget.clientHeight,
          },
          STREAM_STICK_THRESHOLD_PX,
        );
      }}
    >
      <Show when={props.tab.rows.length === 0}>
        <div class="tab-empty-state">
          <div class="empty-emblem" aria-hidden="true">
            <KervanMark size={24} />
          </div>
          <h2>How can I help?</h2>
          <p class="tab-empty-subtitle">
            Ask a question, run a slash command, or pick a starting prompt.
          </p>
          <div class="tab-empty-suggestions">
            <For each={EMPTY_SUGGESTIONS}>
              {(text) => (
                <button
                  type="button"
                  class="empty-suggestion"
                  onClick={() => props.onSuggestion?.(text)}
                >
                  {text}
                </button>
              )}
            </For>
          </div>
        </div>
      </Show>
      <Show when={props.tab.trimmed}>
        <div class="transcript-trimmed" role="note" aria-live="off">
          {"Earlier messages are not kept in this window. "}
          <button
            type="button"
            class="transcript-trimmed-open"
            onClick={() => {
              if (props.onOpenHistory) props.onOpenHistory();
              else props.controller.requestTail("explicit", 100);
            }}
          >
            Open History
          </button>
        </div>
      </Show>
      <For each={props.tab.rows}>
        {(row) => (
          <TranscriptRow
            row={row}
            tab={props.tab}
            onShowDiff={props.onShowDiff}
            onShowImage={props.onShowImage}
            onPermission={(toolUseId, decision) =>
              props.controller.respondPermission(
                props.tab.cwd,
                toolUseId,
                decision,
              )
            }
            onTrust={(key, choice) =>
              props.controller.respondTrust(props.tab.cwd, key, choice)
            }
          />
        )}
      </For>
      <Show when={retryOffer()}>
        {(offer) => (
          <div class="msg-retry-row" role="alert">
            <span>
              <IconBan size={13} class="kv-inline-icon" /> {offer().label}
            </span>{" "}
            <button
              type="button"
              class="msg-retry"
              aria-label="Retry connection"
              onClick={() => props.controller.pressRetry()}
            >
              Retry
            </button>
          </div>
        )}
      </Show>
    </div>
  );
}

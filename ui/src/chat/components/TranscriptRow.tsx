import { For, Show } from "solid-js";
import { IconFileText, IconHistory, IconZap } from "../../components/Icons";
import { BlockView } from "./BlockView";
import type { PermissionDecision, TrustChoice } from "../cardActions";
import type { ChatRow, ChatTab, HistoryMessage } from "../types";

export interface TranscriptRowProps {
  row: ChatRow;
  tab: ChatTab;
  onShowDiff?: (title: string, diff: string) => void;
  onShowImage?: (src: string) => void;
  onPermission?: (toolUseId: string, decision: PermissionDecision) => void;
  onTrust?: (key: string, choice: TrustChoice) => void;
}

function historyRole(message: HistoryMessage): string {
  if (message.role === "user") return "You";
  if (message.role === "assistant") return "Kervan";
  return message.role || "Message";
}

function historyText(message: HistoryMessage): string {
  const text = (message.text ?? "").trim();
  if (text) return text.slice(0, 200) + (text.length > 200 ? "\u2026" : "");
  const tools = Array.isArray(message.tools) ? message.tools.length : 0;
  return tools ? "(" + tools + " tools)" : "...";
}

export function TranscriptRow(props: TranscriptRowProps) {
  const userRow = () => (props.row.kind === "user" ? props.row : null);
  const systemRow = () => (props.row.kind === "system" ? props.row : null);
  const assistantRow = () =>
    props.row.kind === "assistant" ? props.row : null;
  const historyRow = () => (props.row.kind === "history" ? props.row : null);
  return (
    <>
      <Show when={userRow()}>
        {(row) => (
          <div
            class="msg user"
            classList={{ "msg-unsent": Boolean(row().unsentReason) }}
          >
            <Show when={row().text}>
              <div class="msg-body">{row().text}</div>
            </Show>
            <Show when={row().images && row().images!.length > 0}>
              <div class="user-images">
                <For each={row().images ?? []}>
                  {(src) => (
                    <img
                      class="user-msg-image"
                      src={src}
                      alt="Attached image"
                      onClick={() => props.onShowImage?.(src)}
                    />
                  )}
                </For>
              </div>
            </Show>
            <Show when={row().docs && row().docs!.length > 0}>
              <div class="user-docs">
                <For each={row().docs ?? []}>
                  {(doc) => (
                    <span class="user-doc-tag">
                      <IconFileText size={12} class="kv-inline-icon" /> {doc}
                    </span>
                  )}
                </For>
              </div>
            </Show>
            <Show when={row().unsentReason}>
              <div class="msg-unsent-note">{row().unsentReason}</div>
            </Show>
          </div>
        )}
      </Show>
      <Show when={systemRow()}>
        {(row) => (
          <div class="msg assistant system">
            <div class="msg-header">System</div>
            <div class="msg-body">{row().text}</div>
          </div>
        )}
      </Show>
      <Show when={historyRow()}>
        {(row) => (
          <div class="msg assistant history">
            <div class="msg-header">
              <IconHistory size={12} class="kv-inline-icon" />{" "}
              {"History (" +
                String(row().count ?? "") +
                "/" +
                String(row().total ?? "") +
                ")"}
            </div>
            <div class="msg-body history-block">
              <For each={row().messages}>
                {(message) => (
                  <div class="history-row">
                    <span class="history-meta">
                      {(message.timestamp
                        ? message.timestamp.slice(11, 19)
                        : "") +
                        " " +
                        historyRole(message)}
                      <Show
                        when={
                          Array.isArray(message.tools)
                            ? message.tools.length
                            : 0
                        }
                      >
                        {(count) => (
                          <>
                            {" "}
                            <span class="history-tools">
                              <IconZap size={11} class="kv-inline-icon" />
                              {count()}
                            </span>
                          </>
                        )}
                      </Show>
                    </span>
                    <div class="history-text">{historyText(message)}</div>
                  </div>
                )}
              </For>
            </div>
          </div>
        )}
      </Show>
      <Show when={assistantRow()}>
        {(row) => (
          <div class="msg assistant">
            <div class="msg-header">Kervan</div>
            <For each={row().blocks}>
              {(block) => (
                <BlockView
                  block={block}
                  tab={props.tab}
                  onShowDiff={props.onShowDiff}
                  onShowImage={props.onShowImage}
                  onPermission={props.onPermission}
                  onTrust={props.onTrust}
                />
              )}
            </For>
          </div>
        )}
      </Show>
    </>
  );
}

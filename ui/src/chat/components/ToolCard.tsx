import { For, Show } from "solid-js";
import { IconTerminal } from "../../components/Icons";
import { diffSummary, looksLikeDiff } from "../diffPreview";
import {
  formatToolOutputText,
  formatToolSummary,
  isShellToolName,
  safeHref,
  toolImagePrompt,
  toolOutputImages,
  toolOutputText,
  webSearchResults,
} from "../toolCards";
import type { ToolCardState } from "../types";

export interface ToolCardProps {
  card: ToolCardState;
  onShowDiff?: (title: string, diff: string) => void;
  onShowImage?: (src: string) => void;
}

function summaryOf(card: ToolCardState): string {
  if (card.detail) {
    return isShellToolName(card.name)
      ? "$ " + card.detail
      : card.name + " " + card.detail;
  }
  return formatToolSummary(card.name, card.input);
}

export function ToolCard(props: ToolCardProps) {
  const card = () => props.card;
  const isSearch = () =>
    ["WebSearchTool", "Search"].includes(card().name) &&
    !card().isError &&
    card().status === "ok";
  const searchHits = () => webSearchResults(card().output);
  const images = () => toolOutputImages(card().output);
  const outputText = () => toolOutputText(card().name, card().output);
  const isDiff = () =>
    card().status === "ok" &&
    !card().isError &&
    looksLikeDiff(outputText()) &&
    !isSearch() &&
    images().length === 0;
  const diff = () => diffSummary(outputText());

  const statusLabel = () => {
    if (card().status === "running") return "Running";
    if (card().status === "ok") return "Done";
    if (card().status === "retired") return card().retiredLabel ?? "Stopped";
    return "Error";
  };

  const statusClass = () => {
    if (card().status === "running") return "running";
    if (card().status === "ok") return "ok";
    return "err";
  };

  return (
    <details class="tool-call" open={card().status !== "ok"}>
      <summary>
        <IconTerminal size={13} />
        <span class="tool-summary-text">{summaryOf(card())}</span>
        <span class={"tool-status-badge " + statusClass()}>
          {statusLabel()}
        </span>
      </summary>
      <div
        class="tool-body"
        classList={{
          "tool-result-ok": card().status === "ok",
          "tool-result-err":
            card().status === "error" || card().status === "retired",
        }}
      >
        <Show when={card().status === "running"}>
          <span>{"Running\u2026"}</span>
        </Show>
        <Show when={card().status === "retired"}>
          <span>{card().retiredLabel ?? "Stopped"}</span>
        </Show>
        <Show when={card().status === "error"}>
          <span>{formatToolOutputText(card().name, card().output)}</span>
        </Show>
        <Show when={card().status === "ok" && isSearch()}>
          <For each={searchHits()}>
            {(hit) => (
              <div class="tool-search-hit">
                <a
                  href={safeHref(hit.url)}
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  {hit.title}
                </a>
                <br />
                <span class="tool-search-snippet">
                  {hit.snippet.slice(0, 120)}
                </span>
              </div>
            )}
          </For>
        </Show>
        <Show when={card().status === "ok" && images().length > 0}>
          <For each={images()}>
            {(src) => (
              <img
                class="tool-image"
                src={src}
                alt="Tool output image"
                onClick={() => props.onShowImage?.(src)}
              />
            )}
          </For>
          <Show when={toolImagePrompt(card().output)}>
            <div class="tool-image-prompt">
              {toolImagePrompt(card().output)}
            </div>
          </Show>
        </Show>
        <Show when={isDiff()}>
          <span>{"Diff: " + diff().label}</span>
          <br />
          <button
            type="button"
            class="tool-diff-btn"
            aria-label={"View diff: " + diff().label}
            onClick={() =>
              props.onShowDiff?.(
                "Tool Diff: " + (card().name || "Git"),
                outputText(),
              )
            }
          >
            View diff
          </button>
        </Show>
        <Show
          when={
            card().status === "ok" &&
            !isSearch() &&
            images().length === 0 &&
            !isDiff()
          }
        >
          <span>{formatToolOutputText(card().name, card().output)}</span>
        </Show>
      </div>
    </details>
  );
}

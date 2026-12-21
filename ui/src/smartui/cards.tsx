/**
 * Card + metrics (#1238). Card children arrive as already-rendered JSX
 * from the recursive `SmartUINode` switch, keeping this module free of
 * the renderer import cycle. Metric deltas tone by sign (`-` → neg).
 */
import { For, Show, type JSX } from "solid-js";
import { field, recItems, str } from "./fields";
import { isTone, normalizeTone } from "./tones";
import type { SpecNode } from "./types";

export function Card(props: { node: SpecNode; children?: JSX.Element }) {
  const tone = normalizeTone(field(props.node, "tone"), "default");
  return (
    <div class={"sui-card sui-tone-" + tone}>
      <Show when={field(props.node, "title")}>
        <div class="sui-card-title">{str(field(props.node, "title"))}</div>
      </Show>
      {props.children}
    </div>
  );
}

export function Metrics(props: { node: SpecNode }) {
  return (
    <div class="sui-metrics">
      <For each={recItems(props.node, "items")}>
        {(m) => {
          const cls =
            "sui-metric" +
            (isTone(m.tone) ? " sui-tone-" + normalizeTone(m.tone, "") : "");
          return (
            <div class={cls}>
              <div class="sui-metric-value">{str(m.value)}</div>
              <div class="sui-metric-label">{str(m.label)}</div>
              <Show when={m.delta}>
                <div
                  class={
                    "sui-metric-delta " +
                    (String(m.delta).startsWith("-") ? "sui-neg" : "sui-pos")
                  }
                >
                  {str(m.delta)}
                </div>
              </Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}

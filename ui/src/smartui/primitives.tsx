/**
 * Text primitives (#1238): heading, text, alert, progress, kv, timeline.
 * All dynamic strings render as JSX text children (Solid text nodes) —
 * never as markup. Tones normalise through `tones.ts` with the same
 * per-component fallbacks as the vanilla renderer.
 */
import { For, Show } from "solid-js";
import { arr, field, num, recItems, str } from "./fields";
import { clampProgress } from "./progress";
import { normalizeTone } from "./tones";
import type { SpecNode } from "./types";

export { clampProgress, progressPercent } from "./progress";

const HEADING_LEVELS = [1, 2, 3, 4, 5, 6];

export function Heading(props: { node: SpecNode }) {
  const level = num(field(props.node, "level"));
  const cls =
    "sui-heading" + (HEADING_LEVELS.includes(level) ? " sui-h" + level : "");
  return <div class={cls}>{str(field(props.node, "text"))}</div>;
}

export function Text(props: { node: SpecNode }) {
  return <p class="sui-text">{str(field(props.node, "text"))}</p>;
}

export function Alert(props: { node: SpecNode }) {
  const tone = normalizeTone(field(props.node, "tone"), "info");
  return (
    <div class={"sui-alert sui-tone-" + tone}>
      <Show when={field(props.node, "title")}>
        <div class="sui-alert-title">{str(field(props.node, "title"))}</div>
      </Show>
      <Show when={field(props.node, "text")}>
        <div class="sui-alert-text">{str(field(props.node, "text"))}</div>
      </Show>
    </div>
  );
}

export function Progress(props: { node: SpecNode }) {
  const tone = normalizeTone(field(props.node, "tone"), "accent");
  const c = clampProgress(field(props.node, "value"), field(props.node, "max"));
  return (
    <div class="sui-progress">
      <div class="sui-progress-head">
        <span>{str(field(props.node, "label"))}</span>
        <span class="sui-progress-val">
          {c.value} / {c.max}
        </span>
      </div>
      <div class="sui-progress-bar">
        <div
          class={"sui-progress-fill sui-tone-" + tone}
          style={{ width: (c.value / c.max) * 100 + "%" }}
        />
      </div>
    </div>
  );
}

export function Kv(props: { node: SpecNode }) {
  return (
    <div class="sui-kv">
      <For each={recItems(props.node, "items")}>
        {(kv) => (
          <>
            <div class="sui-kv-k">{str(kv.k)}</div>
            <div class="sui-kv-v">{str(kv.v)}</div>
          </>
        )}
      </For>
    </div>
  );
}

export function Timeline(props: { node: SpecNode }) {
  return (
    <div class="sui-timeline">
      <For each={recItems(props.node, "items")}>
        {(it) => {
          const tone = normalizeTone(it.tone, "default");
          return (
            <div class="sui-tl-row">
              <span class={"sui-tl-dot sui-tone-" + tone} />
              <div class="sui-tl-body">
                <div class="sui-tl-head">
                  <span class="sui-tl-title">{str(it.title)}</span>
                  <Show when={it.when}>
                    <span class="sui-tl-when">{str(it.when)}</span>
                  </Show>
                </div>
                <Show when={it.detail}>
                  <div class="sui-tl-detail">{str(it.detail)}</div>
                </Show>
              </div>
            </div>
          );
        }}
      </For>
    </div>
  );
}

/** Children of a node as raw values (for the recursive renderer). */
export function childNodes(node: SpecNode): unknown[] {
  return arr(field(node, "children"));
}

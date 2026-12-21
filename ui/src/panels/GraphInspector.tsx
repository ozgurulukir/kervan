/**
 * Graph inspector drawer (#1239): labelled rows for the clicked
 * causal node / team agent / generic SVG node. All values render
 * as text nodes.
 */
import { For, Show } from "solid-js";
import type { InspectorModel } from "./graphInspector";

export function GraphInspector(props: {
  model: InspectorModel | null;
  onClose?: () => void;
}) {
  return (
    <Show when={props.model}>
      {(model) => (
        <div class="graph-inspector-drawer">
          <div class="inspector-head">
            <span class="inspector-title">{model().title}</span>
            <button
              type="button"
              class="btn-secondary"
              onClick={() => props.onClose?.()}
            >
              Close
            </button>
          </div>
          <Show when={model().badge}>
            <div class="inspector-row">
              <div class="inspector-label">Type &amp; Status</div>
              <span class={"inspector-badge " + model().badgeClass}>
                {model().badge}
              </span>
            </div>
          </Show>
          <For each={model().rows}>
            {(row) => (
              <div class="inspector-row">
                <div class="inspector-label">{row.label}</div>
                <div class="inspector-val">{row.value}</div>
              </div>
            )}
          </For>
        </div>
      )}
    </Show>
  );
}

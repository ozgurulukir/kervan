/**
 * One feed row's reaction affordance (#1238, #318). The bar holds no
 * state of its own: pressed state comes from the injected store via
 * `reactionState`, so a rebuild redraws exactly what localStorage
 * holds. Glyph and label come from the allowlist table, never from
 * the event or from storage.
 */
import { For } from "solid-js";
import { reactionState, type ReactionValue } from "./reactions";

export function ReactionBar(props: {
  map: Record<string, unknown>;
  reactionKey: string;
  onToggle: (key: string, value: ReactionValue) => void;
}) {
  return (
    <span class="sui-tl-react" role="group" aria-label="Row reactions">
      <For each={reactionState(props.map, props.reactionKey)}>
        {(r) => (
          <button
            type="button"
            class={
              "sui-tl-react-btn sui-react-" +
              r.value +
              (r.pressed ? " sui-react-on" : "")
            }
            title={r.label}
            aria-label={r.label}
            aria-pressed={r.pressed}
            onClick={() => props.onToggle(props.reactionKey, r.value)}
          >
            {r.glyph}
          </button>
        )}
      </For>
    </span>
  );
}

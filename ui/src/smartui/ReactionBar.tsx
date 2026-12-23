/**
 * One feed row's reaction affordance (#1238, #318). The bar holds no
 * state of its own: pressed state comes from the injected store via
 * `reactionState`, so a rebuild redraws exactly what localStorage
 * holds. Glyph and label come from the allowlist table, never from
 * the event or from storage.
 */
import { For } from "solid-js";
import { REACTION_SET, type ReactionValue } from "./reactions";

export function ReactionBar(props: {
  reactionKey: string;
  value?: ReactionValue | string;
  map?: Record<string, unknown>;
  onToggle: (key: string, value: ReactionValue) => void;
}) {
  const current = (): string => {
    if ("value" in props) return String(props.value || "");
    const map = props.map;
    return map && typeof map === "object" && props.reactionKey
      ? String(map[props.reactionKey] || "")
      : "";
  };
  return (
    <span class="sui-tl-react" role="group" aria-label="Row reactions">
      <For each={REACTION_SET}>
        {(r) => {
          const pressed = () => current() === r.value;
          return (
            <button
              type="button"
              class={
                "sui-tl-react-btn sui-react-" +
                r.value +
                (pressed() ? " sui-react-on" : "")
              }
              title={r.label}
              aria-label={r.label}
              aria-pressed={pressed()}
              onClick={() => props.onToggle(props.reactionKey, r.value)}
            >
              {r.glyph}
            </button>
          );
        }}
      </For>
    </span>
  );
}

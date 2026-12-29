/**
 * Tier-1 opt-in filter toolbar for the activity feed (#1344, split out of
 * FeedView without changing its markup or reactivity). Search input is
 * debounced by the parent; kind and tone filters update the same signal.
 */
import { For, type Setter } from "solid-js";
import { FEED_KIND_OPTIONS, FEED_TONE_OPTIONS } from "./feed";
import { field, str } from "./fields";
import type { FeedFilterState, SpecNode } from "./types";

export function FeedFilterTools(props: {
  node: SpecNode;
  filter: FeedFilterState;
  setFilter: Setter<FeedFilterState>;
  onSearchInput: (value: string) => void;
}) {
  return (
    <div class="sui-feed-tools">
      <input
        type="search"
        class="sui-feed-search"
        placeholder={
          str(field(props.node, "searchPlaceholder")) || "Filter events…"
        }
        aria-label={
          str(field(props.node, "searchLabel")) || "Filter feed events"
        }
        onInput={(e) => props.onSearchInput(e.currentTarget.value)}
      />
      <select
        class="sui-feed-kind"
        aria-label={
          str(field(props.node, "kindLabel")) || "Filter by event kind"
        }
        onChange={(e) =>
          props.setFilter((f) => ({ ...f, kind: e.currentTarget.value }))
        }
      >
        <option value="">
          {str(field(props.node, "anyKindLabel")) || "All kinds"}
        </option>
        <For each={FEED_KIND_OPTIONS}>
          {(o) => <option value={o.value}>{o.label}</option>}
        </For>
      </select>
      <div class="sui-feed-tones">
        <For each={FEED_TONE_OPTIONS}>
          {(t) => (
            <button
              type="button"
              class={"sui-feed-tone sui-tone-" + t.value}
              aria-pressed={props.filter.tone === t.value}
              onClick={() =>
                props.setFilter((f) => ({
                  ...f,
                  tone: f.tone === t.value ? "" : t.value,
                }))
              }
            >
              {t.label}
            </button>
          )}
        </For>
      </div>
    </div>
  );
}

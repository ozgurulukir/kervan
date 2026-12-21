/**
 * Causal-graph time-travel scrubber (#1239): prev/next/live buttons
 * plus a seq slider bounded by the `catalogHistory` reply. Scrub
 * dispatches are debounced by the parent (150 ms, as legacy).
 */
import { Show } from "solid-js";

export interface GraphScrubberProps {
  minSeq: number;
  maxSeq: number;
  /** `null` means live head. */
  currentSeq: number | null;
  timestamp: string;
  disabled?: boolean;
  onScrub: (seq: number) => void;
  onPrev: () => void;
  onNext: () => void;
  onLive: () => void;
}

export function GraphScrubber(props: GraphScrubberProps) {
  const effectiveSeq = () => props.currentSeq ?? props.maxSeq;
  const isLive = () => props.currentSeq === null;
  return (
    <div class="graph-time-travel-bar">
      <button
        type="button"
        disabled={props.disabled}
        onClick={() => props.onPrev()}
      >
        {"\u25C0 Prev"}
      </button>
      <input
        type="range"
        class="graph-scrub-slider"
        min={props.minSeq}
        max={props.maxSeq}
        value={effectiveSeq()}
        disabled={props.disabled}
        aria-label="Catalog sequence"
        onInput={(event) =>
          props.onScrub(parseInt(event.currentTarget.value, 10))
        }
      />
      <button
        type="button"
        disabled={props.disabled}
        onClick={() => props.onNext()}
      >
        {"Next \u25B6"}
      </button>
      <button
        type="button"
        class={isLive() ? "active" : ""}
        disabled={props.disabled}
        onClick={() => props.onLive()}
      >
        Live
      </button>
      <span class="graph-seq-badge">
        {"Seq: " + effectiveSeq() + " / " + props.maxSeq}
      </span>
      <Show when={props.timestamp}>
        <span class="graph-timestamp-badge">{props.timestamp}</span>
      </Show>
    </div>
  );
}

import { Show } from "solid-js";
import type { ChatStatus, RetryOffer } from "../types";

export interface StatusBarProps {
  status: ChatStatus;
  retryOffer: RetryOffer | null;
  onRetry: () => void;
}

export function StatusBar(props: StatusBarProps) {
  return (
    <div id="status-bar" class="status-bar">
      <span
        id="status-text"
        role="status"
        aria-live="polite"
        class={props.status.tone}
      >
        {props.status.text}
      </span>
      <Show when={props.retryOffer}>
        <button
          type="button"
          class="status-retry"
          aria-label="Retry connection"
          onClick={() => props.onRetry()}
        >
          Retry
        </button>
      </Show>
    </div>
  );
}

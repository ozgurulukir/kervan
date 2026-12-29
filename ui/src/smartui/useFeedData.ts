/**
 * Shared rotating-feed data subscription + change-gated polling (#1344).
 * Both the activity feed and run telemetry read the same live feed path:
 * subscribe for push updates, refresh on the poll interval as fallback,
 * and release both in `onCleanup` (so the store sends `unwatch`).
 * Callers own their signal updates; this seam only owns the timers and
 * the subscription lifecycle.
 */
import { batch, onCleanup } from "solid-js";
import type { DatasetStore } from "./live";

export interface FeedDataOptions {
  store?: DatasetStore;
  path: string;
  maxRows: number;
  pollMs: number;
  onBody: (body: unknown) => void;
  onFailure: () => void;
}

export function useFeedData(opts: FeedDataOptions): void {
  const { store, path, maxRows, pollMs, onBody, onFailure } = opts;
  if (!store) {
    batch(onFailure);
    return;
  }
  const off = store.subscribe(path, onBody, { tail: maxRows });
  const poll = (): void => {
    store
      .refresh(path, { tail: maxRows })
      .then((snap) => onBody(snap.body))
      .catch(() => batch(onFailure));
  };
  poll();
  const timer = setInterval(poll, pollMs);
  onCleanup(() => {
    clearInterval(timer as ReturnType<typeof setInterval>);
    off();
  });
}

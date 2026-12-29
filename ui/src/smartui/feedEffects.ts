/**
 * Derived head chip and host-event effects for the activity feed (#1344).
 * Both read the reactive `win()` accessor (the unfiltered window when a
 * filter is active, otherwise the visible view), so their subscriptions
 * stay identical to the original inline FeedView memos/effects.
 */
import { createEffect, createMemo, type Accessor } from "solid-js";
import { wakeAge } from "./feed";
import { recordSeenId } from "./feedSeen";
import type { FeedEvent } from "./types";

/** Age chip for the newest `session.wake` event in the window. */
export function wakeChipLabel(win: Accessor<FeedEvent[]>): Accessor<string> {
  return createMemo(() => {
    let latest: FeedEvent | null = null;
    for (const ev of win()) {
      if (
        ev.kind === "session.wake" &&
        (!latest || String(ev.ts) > String(latest.ts))
      ) {
        latest = ev;
      }
    }
    const age = latest ? wakeAge(latest.ts) : null;
    return age ? "last wake " + age : "no wake seen";
  });
}

/** mailbox.delivered correlation ids → host refresh hook (parity). */
export function useMailboxDelivered(win: Accessor<FeedEvent[]>): void {
  const seenMail = new Set<string>();
  createEffect(() => {
    const fresh: string[] = [];
    for (const ev of win()) {
      if (ev.kind === "mailbox.delivered" && ev.correlation_id) {
        const id = String(ev.correlation_id);
        if (recordSeenId(seenMail, id)) {
          fresh.push(id);
        }
      }
    }
    if (fresh.length) {
      try {
        document.dispatchEvent(
          new CustomEvent("kervan:mailbox-delivered", {
            detail: { ids: fresh },
          }),
        );
      } catch {
        // No CustomEvent — the host panel's own timer still refreshes.
      }
    }
  });
}
